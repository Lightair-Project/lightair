//! macOS and Windows: recording, streaming and the replay buffer, made by Lightair's own
//! encoders and outputs.
//!
//! - **Pictures:** each canvas's compositor hands its finished frames over
//!   (the compositor calls [`frame`]). A thread per canvas in use stamps each frame,
//!   places it on the canvas's frame grid and gives it to the canvas's video encoders
//!   (`lightair-encode`'s VideoToolbox sessions on macOS, the GPU's Media Foundation encoder on
//!   Windows): each copies the frame into a picture of its own (scaled when the encoder's size
//!   differs) and encodes it, so the compositor's buffer goes back to it at once. While the
//!   compositor hands nothing over, the last frame is repeated, so a stream never stalls.
//! - **Sound:** the audio engine's Program and mixes come straight from the mixer
//!   (`audio_host::tap_mix`) and are encoded to AAC, or Opus for WHIP.
//! - **One clock:** pictures are stamped with the frame time when they're handed over, sound
//!   with the mixer's block times; both are `crate::clock`'s, so picture and sound line
//!   up the same way in every file and stream, whatever the compositor's own timing.
//! - **Sharing:** recordings, destinations and replay buffers whose settings match share one
//!   video encoder per canvas and one audio encoder per mix.
//! - **Outputs:** recordings go to `lightair-encode`'s crash-safe writer (MP4, MOV, MKV, several
//!   audio tracks, markers as chapters) on a thread of their own; streams go out through
//!   `lightair-feed`'s RTMP(S) and SRT senders and `lightair-engine`'s WHIP sender; replay buffers
//!   keep the last N seconds of packets and write a clip on request. Their state goes to
//!   [`outputs::runtime`], where the interface reads it.
//! - **Pictures out as they are:** the virtual camera and NDI take a canvas's frames unencoded
//!   through a tap ([`add_tap`]): each frame copied into a picture of the tap's own (read back
//!   into memory on Windows), then handed to a thread of its own that sends it (the camera
//!   extension's sink queue or the Windows camera's shared memory, NDI's runtime).
//! - **The program for guests** (`guests`): H.264 encoders of their own, one per version guests
//!   take (Normal within 960×540, Small within 480×270), at most 30 frames a second, no B-frames,
//!   a keyframe whenever a guest asks, each at its own fixed rate; their pictures go to
//!   `lightair-guests` as Annex B. Each runs only while a guest takes that version.
//! - **The RTSP server** is fed by a canvas's H.264 encoder (one already running without
//!   B-frames when there is one) and the Program's AAC encoder.
//! - **Following the primary canvas:** when another canvas becomes primary (another workspace
//!   opened), whatever took the primary canvas's frames moves to it ([`canvas_moved`]), so the
//!   outputs on the primary canvas carry on.
//!
//! Engine thread for everything that starts, stops or changes an output; the compositor's
//! threads call [`frame`] and [`uses`].

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError, bounded, unbounded};
#[cfg(target_os = "macos")]
use lightair_encode::apple::{
    AudioEncoder, AudioSettings, EncodedAudio, Hardware, InputFormat, VideoEncoder, VideoOutput, VideoSettings,
};
use lightair_encode::share::{Rank, Seat, Share};
#[cfg(windows)]
use lightair_encode::windows::{
    AudioEncoder, AudioSettings, EncodedAudio, Hardware, InputFormat, VideoEncoder, VideoOutput, VideoSettings,
};
use lightair_encode::{
    AudioCodec, AudioFormat, Color, Container as FileContainer, H264Profile, NalLayout, Packet, ProRes, Recorder,
    RecorderOptions, TrackFormat, TrackSpec, VideoCodec, VideoFormat,
};
use lightair_engine::whip::WhipSender;
use lightair_feed::net::Bind;
use lightair_feed::ts::{AudioConfig, Muxer, NalFormat, VideoCodec as TsCodec};
use lightair_feed::{RtmpAudioTrack, RtmpSender, RtmpTarget, RtmpTrack, RtmpTracks, RtmpVideo, SrtSender};
use lightair_model::{Id, ProResFlavour, RateControl, VideoProfile};
use parking_lot::Mutex;

#[cfg(windows)]
#[path = "own_outputs_win.rs"]
mod pictures;

mod failover;
use failover::Failover;

use crate::outputs::{
    self, ClipsConfig, Container, EncoderConfig, OutputKey, OutputState, OutputStatus, ReconnectInfo, RecordingConfig,
    StreamConfig, StreamProtocol, runtime,
};

/// The compositor's frames are this old at most before the last one is repeated.
const STALE: Duration = Duration::from_millis(250);
/// Frames waiting for a canvas's encoders at most; more are dropped (the encoders are behind).
const QUEUED_FRAMES: usize = 3;
/// The sample rate an audio encoder takes for `codec`: Opus is always 48 kHz (the engine's sound
/// is resampled to it), AAC takes the audio engine's own rate (48 or 44.1 kHz), so an encode
/// says the rate its samples are at.
fn sound_rate(codec: AudioCodec) -> u32 {
    match codec {
        AudioCodec::Opus => 48_000,
        _ => crate::audio_host::engine_rate(),
    }
}
const CHANNELS: u32 = 2;
/// Sound kept while a recording waits for its first picture.
const PREROLL_NS: i64 = 5_000_000_000;
/// How often a stream's connection is looked at.
const WATCH: Duration = Duration::from_millis(250);
/// Reconnect tries when a destination says nothing.
const DEFAULT_RETRIES: u32 = 20;

// ---------------------------------------------------------------- the switch and the clock

/// Whether Lightair makes the outputs: with its own compositor and mixer on. Read once.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::show::own() && crate::audio_host::mixer_on())
}

/// The program clock (`crate::clock`), which the audio times are on.
fn now_ns() -> i64 {
    crate::clock::now_ns() as i64
}

/// When a frame handed over now was made: now (the compositor hands each over as it's drawn).
fn stamp() -> i64 {
    now_ns()
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// ---------------------------------------------------------------- packets and sinks

pub use crate::buffers::Buffer;
pub use pictures::TapFn;
#[cfg(target_os = "macos")]
use pictures::TapFormat;
#[cfg(windows)]
pub use pictures::{Picture, TapFormat};

/// A finished compositor frame on its way to a canvas's encoders.
struct Frame(Buffer);

// SAFETY: Lightair's buffers are reference counted thread-safely, and a finished frame isn't
// written while it's handed over.
unsafe impl Send for Frame {}

/// One encoded picture or sound, shared by every output it goes to.
struct Pkt {
    data: Vec<u8>,
    pts: i64,
    dts: i64,
    key: bool,
}

/// Where an encoder's packets go: a recording, a destination, a replay buffer. Called on the
/// encoders' threads; never blocks.
trait Sink: Send + Sync {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>);
    /// `track`: the sound track this encoder is to the output (0 the first).
    fn audio(&self, track: usize, packet: &Arc<Pkt>);
}

// ---------------------------------------------------------------- video encoders

/// What decides whether two outputs of one canvas can share a video encoder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VideoKey {
    codec: VideoCodec,
    width: u32,
    height: u32,
    /// Every this many canvas frames.
    divisor: u32,
    kbps: u32,
    cbr: bool,
    /// Milliseconds between keyframes.
    keyint_ms: u32,
    reorder: bool,
    /// B-frames between references when reordering (`None`: the encoder's own).
    bframes: Option<u32>,
    /// H.264's profile.
    profile: H264Profile,
    /// The level, ten times it (`None`: the encoder's own).
    level: Option<u8>,
    /// A ceiling over the average when it isn't constant, kbps (`None`: the encoder's own).
    peak: Option<u32>,
    /// Constant quality instead of the bitrate, percent (`None`: the bitrate).
    quality: Option<u8>,
    /// Spatial adaptive quantisation (`None`: the encoder's own choice).
    spatial_aq: Option<bool>,
    /// Scaled down by picking pixels (fast), not averaging them.
    fast_scale: bool,
    /// AV1 in 10 bits (HEVC's is the codec's `main10`).
    av1_ten_bit: bool,
    /// HEVC with an alpha layer: the picture's transparency kept (macOS).
    alpha: bool,
    /// The GPU maker whose encoder the settings chose, as a PCI vendor id (Windows; 0: any).
    maker: u32,
    /// Its bitrate follows its outputs' connections: the slowest of them (streams with
    /// adaptive bitrate). Kept apart from encoders at a fixed bitrate.
    adapts: bool,
    /// Non-zero: one output's own (a multitrack stream's track).
    owner: u64,
    /// A software encoder, on the processor ("Software (H.264)", software AV1).
    software: bool,
    /// The colour it encodes and tags: its canvas's, as its outputs carry it ([`encoded_colour`]).
    color: Color,
}

/// How an output carries its canvas's colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    /// Streams, the virtual camera, NDI and RTSP: BT.709's primaries and matrix, limited range,
    /// what platforms and apps expect (a Display P3 canvas converted to Rec.709).
    Stream,
    /// Recordings and clips: the canvas's own colour; `range` overrides the canvas's.
    File { range: Option<lightair_model::ColourRange> },
}

/// Whether an encoder of `codec` here is fed through a conversion that can change primaries
/// (VideoToolbox's pixel transfer, macOS). Elsewhere a Display P3 canvas's recordings stay in
/// BT.709's primaries, as the compositor draws them, and are tagged so.
fn converts_gamut(codec: VideoCodec) -> bool {
    cfg!(target_os = "macos") && codec != VideoCodec::Av1
}

/// The colour an output of a canvas with `colour` is encoded in and tagged with (ITU-T H.273
/// code points). The compositor draws every canvas sRGB-encoded in BT.709's primaries, so sRGB
/// and Rec.709 differ in the transfer tag only (the same pixels; Rec.709's is what editing and
/// broadcast tools expect, sRGB's is what players show as drawn); a Display P3 recording is
/// converted into P3's primaries where `gamut` allows it.
pub fn encoded_colour(colour: lightair_model::CanvasColour, carry: Carry, gamut: bool) -> Color {
    use lightair_model::{ColourMatrix, ColourRange, ColourSpace};
    let file = match carry {
        Carry::File { range } => Some(range.unwrap_or(colour.range)),
        Carry::Stream => None,
    };
    let (primaries, transfer) = match (colour.space, file.is_some()) {
        (ColourSpace::Srgb, _) => (1, 13),
        (ColourSpace::Rec709, _) | (ColourSpace::DisplayP3, false) => (1, 1),
        (ColourSpace::DisplayP3, true) if gamut => (12, 13),
        (ColourSpace::DisplayP3, true) => (1, 13),
    };
    // (an HDR canvas's SDR copy: BT.709's matrix whatever the canvas's)
    let chosen = if colour.is_hdr() { ColourMatrix::Bt709 } else { colour.matrix() };
    let matrix = match (file, chosen) {
        (None, _) | (_, ColourMatrix::Bt709) => 1,
        (_, ColourMatrix::Bt601) => 6,
        (_, ColourMatrix::Bt2020) => 9,
    };
    Color { primaries, transfer, matrix, full_range: file == Some(ColourRange::Full) }
}

/// What an output of `canvas` (a recording or a stream; `av1`: encoded in AV1) carries, in words
/// for its settings: "Rec.709 · Limited, converted from Display P3", "sRGB · Full, same as the
/// canvas".
pub fn colour_summary(workspace: &lightair_model::Workspace, canvas: Id, carry: Carry, av1: bool) -> String {
    use lightair_model::{ColourRange, ColourSpace};
    let colour = workspace.canvas_colour(canvas);
    let c = encoded_colour(colour, carry, converts_gamut(if av1 { VideoCodec::Av1 } else { VideoCodec::H264 }));
    let space = match (c.primaries, c.transfer) {
        (12, _) => ColourSpace::DisplayP3,
        (_, 13) => ColourSpace::Srgb,
        _ => ColourSpace::Rec709,
    };
    let range = if c.full_range { ColourRange::Full } else { ColourRange::Limited };
    let ours = format!("{} · {}", space.label(), range.label());
    if space == colour.space && range == colour.range {
        format!("{ours}, same as the canvas")
    } else if space != colour.space {
        format!("{ours}, converted from {}", colour.space.label())
    } else {
        ours
    }
}

/// The range recordings are set to (Recording's Quality), `None` following their canvas.
fn recording_range() -> Option<lightair_model::ColourRange> {
    crate::show::snapshot().and_then(|s| s.workspace.outputs.recording.range)
}

/// The colour of `canvas`'s outputs carried as `carry`, from the workspace as it is now: an HDR
/// canvas's own HDR where the output keeps it ([`keeps_hdr`]), else as [`encoded_colour`] says.
fn colour_of(canvas: Id, carry: Carry, codec: VideoCodec) -> Color {
    let ws = crate::show::snapshot();
    let colour = ws.as_ref().map(|s| s.workspace.canvas_colour(canvas)).unwrap_or_default();
    let sdr_copy = ws.as_ref().is_some_and(|s| s.workspace.outputs.recording.sdr_copy);
    match hdr_colour(colour, carry, codec, sdr_copy) {
        Some(c) => c,
        None => encoded_colour(colour, carry, converts_gamut(codec)),
    }
}

/// Whether an output of an HDR canvas keeps its HDR: recordings and clips (unless Recording's
/// Dynamic range says "SDR copy") encoded where it can be carried: HEVC Main 10 or ProRes through
/// VideoToolbox (macOS: the canvas's float frames converted by its pixel transfer). Streams,
/// H.264, AV1 (a software encoder fed 8-bit pictures here) and Windows take the SDR copy.
fn keeps_hdr(carry: Carry, codec: VideoCodec, sdr_copy: bool) -> bool {
    cfg!(target_os = "macos")
        && matches!(carry, Carry::File { .. })
        && !sdr_copy
        && matches!(codec, VideoCodec::Hevc { main10: true } | VideoCodec::ProRes(_))
}

/// An HDR canvas's colour as an output that keeps it carries it: BT.2020's primaries and matrix
/// (or the canvas's chosen matrix), PQ (16) or HLG (18), the canvas's range (or the
/// recording's); `None` for an SDR canvas or an output that takes the SDR copy.
fn hdr_colour(colour: lightair_model::CanvasColour, carry: Carry, codec: VideoCodec, sdr_copy: bool) -> Option<Color> {
    use lightair_model::{ColourMatrix, ColourRange, DynamicRange};
    if !colour.is_hdr() || !keeps_hdr(carry, codec, sdr_copy) {
        return None;
    }
    let range = match carry {
        Carry::File { range } => range.unwrap_or(colour.range),
        Carry::Stream => ColourRange::Limited,
    };
    let matrix = match colour.matrix() {
        ColourMatrix::Bt709 => 1,
        ColourMatrix::Bt601 => 6,
        ColourMatrix::Bt2020 => 9,
    };
    let transfer = if colour.dynamic_range == DynamicRange::Hlg { 18 } else { 16 };
    Some(Color { primaries: 9, transfer, matrix, full_range: range == ColourRange::Full })
}

/// Whether `color` is HDR (PQ or HLG): its encoder takes the canvas's float frames.
fn is_hdr_color(color: &Color) -> bool {
    matches!(color.transfer, 16 | 18)
}

/// What VideoToolbox is given: the compositor's BGRA as it is when the encoder's own conversion
/// gives the colour (BT.709's matrix, limited range, BT.709's primaries); else Y'CbCr made by the
/// pixel transfer (the matrix, range and primaries converted there), at the codec's precision.
#[cfg(target_os = "macos")]
fn input_for(codec: VideoCodec, color: &Color) -> InputFormat {
    if color.matrix == 1 && !color.full_range && color.primaries == 1 {
        return InputFormat::Bgra;
    }
    match codec {
        VideoCodec::Hevc { main10: true } => InputFormat::P010,
        VideoCodec::ProRes(ProRes::P4444 | ProRes::P4444Xq) => InputFormat::P410,
        VideoCodec::ProRes(_) => InputFormat::P210,
        _ => InputFormat::Nv12,
    }
}

/// Windows' encoders convert BGRA themselves, to their settings' colour.
#[cfg(windows)]
fn input_for(_codec: VideoCodec, _color: &Color) -> InputFormat {
    InputFormat::Bgra
}

/// The media engine, shared by every encoder here (`lightair_encode::share`).
static SHARE: Share = Share::new();

/// Pictures an encoder always holds: a few with B-frames; on Windows its pipeline's too.
fn holds(reorder: bool) -> u64 {
    let frames = if reorder { 3 } else { 0 };
    if cfg!(windows) { frames + 3 } else { frames }
}

/// A raw recording's parts keep one picture in this many now (1: all of them): fewer when the media
/// engine can't take everything, so what's live and the finished video lose nothing.
pub fn parts_keep_one_in() -> u32 {
    SHARE.step()
}

type Subs = Arc<Mutex<Vec<(u64, Arc<dyn Sink>)>>>;

/// A canvas's video encoder and the outputs it feeds.
struct VideoPipe {
    /// A raw recording's part: its pictures lately.
    last: Mutex<LastPictures>,
    key: VideoKey,
    /// Its place on the media engine: what's live goes first, a raw recording's parts last.
    seat: Arc<Seat>,
    /// The canvas whose frames it encodes (another when the primary canvas moves).
    canvas: Mutex<Id>,
    encoder: Engine,
    subs: Subs,
    /// Frames not encoded: the copy failed or the encoder dropped them.
    skipped: Arc<AtomicU32>,
    /// Frames given to the encoder.
    fed: AtomicU64,
    /// A track of a multitrack stream: the stream's keyframe beat and this canvas's place in it.
    gop: Option<(Arc<Gop>, usize)>,
    /// Otherwise its own beat: the next keyframe is due at this time, a whole number of keyframe
    /// intervals after its first.
    next_key_ns: AtomicI64,
    /// The time of the last picture given to the encoder as a keyframe.
    key_fed_ns: AtomicI64,
    /// The latest time of the pictures handed to the outputs (set under `subs`' lock).
    out_ns: Arc<AtomicI64>,
    /// Adaptive bitrate: what each output's connection can carry now (kbps), by output; the
    /// encoder runs at the lowest.
    wants: Mutex<Vec<(u64, u32)>>,
    /// The bitrate the encoder runs at now (kbps).
    now_kbps: AtomicU32,
    /// Its set bitrate (kbps): `key.kbps`, or what a live change set since.
    set_kbps: AtomicU32,
}

/// Where a multitrack stream's pictures stand on a canvas frame: not yet sent, a keyframe, or
/// an ordinary picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Beat {
    Wait,
    Key,
    Frame,
}

/// One canvas's tracks in a [`Gop`].
struct GopCanvas {
    /// Every this many canvas frames each of its tracks takes one (the divisors' least common
    /// multiple): keyframes only fall there.
    step: i64,
    /// The last canvas frame decided, and what for.
    slot: i64,
    beat: Beat,
    started: bool,
    /// The next keyframe is due at this time.
    next_ns: i64,
    /// Keyframe requests answered.
    answered: u64,
}

/// How far ahead of the frame it's seen at a multitrack stream's asked-for keyframe comes.
const ASK_AHEAD_NS: i64 = 50_000_000;

/// The keyframes of a multitrack stream's tracks: every track of a canvas makes its keyframes
/// on the same canvas frames (the same times), every keyframe interval on the program clock and
/// when the connection asks for one, so the renditions switch cleanly. Its tracks wait for
/// the first keyframe once the stream is set up.
struct Gop {
    every_ns: i64,
    /// When the stream's first keyframe is: every canvas starts there, not at its own first frame.
    start_ns: AtomicI64,
    /// When the newest keyframe request (`asked_for`, a count of `asked`) is answered on every
    /// canvas: set by the first canvas to see it, a few frames ahead so every canvas still has
    /// that frame to come.
    asked_at: AtomicI64,
    asked_for: AtomicU64,
    ready: AtomicBool,
    asked: AtomicU64,
    canvases: Mutex<Vec<GopCanvas>>,
}

impl Gop {
    fn new(keyint_s: u32, steps: &[i64]) -> Gop {
        let canvases = steps
            .iter()
            .map(|&step| GopCanvas {
                step: step.max(1),
                slot: i64::MIN,
                beat: Beat::Wait,
                started: false,
                next_ns: 0,
                answered: 0,
            })
            .collect();
        Gop {
            every_ns: keyint_s.max(1) as i64 * 1_000_000_000,
            start_ns: AtomicI64::new(i64::MIN),
            asked_at: AtomicI64::new(i64::MIN),
            asked_for: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            asked: AtomicU64::new(0),
            canvases: Mutex::new(canvases),
        }
    }

    /// What canvas `canvas`'s frame `slot` (shown at `pts`) is to its tracks. Decided once per
    /// frame, by the first track to ask, so every track of the canvas does the same.
    fn beat(&self, canvas: usize, slot: i64, pts: i64) -> Beat {
        let mut canvases = self.canvases.lock();
        let Some(c) = canvases.get_mut(canvas) else { return Beat::Frame };
        if c.slot == slot {
            return c.beat;
        }
        let asked = self.asked.load(Ordering::Acquire);
        // a keyframe asked for: due at one time on every canvas (all under the canvases' lock)
        let ask_due = asked != c.answered && {
            if self.asked_for.load(Ordering::Relaxed) != asked {
                self.asked_for.store(asked, Ordering::Relaxed);
                self.asked_at.store(pts + ASK_AHEAD_NS, Ordering::Relaxed);
            }
            pts >= self.asked_at.load(Ordering::Relaxed)
        };
        let beat = if !self.ready.load(Ordering::Acquire) {
            Beat::Wait
        } else if slot.rem_euclid(c.step) != 0 {
            if c.started { Beat::Frame } else { Beat::Wait }
        } else if !c.started && pts < self.start_ns.load(Ordering::Acquire) {
            // another canvas started the stream later than this frame: start with it
            Beat::Wait
        } else if !c.started || pts >= c.next_ns || ask_due {
            if !c.started {
                let _ = self.start_ns.compare_exchange(i64::MIN, pts, Ordering::AcqRel, Ordering::Acquire);
            }
            c.started = true;
            c.answered = asked;
            // whole intervals from the stream's first keyframe (every canvas starts there), so
            // the first interval is as long as the others
            let start = self.start_ns.load(Ordering::Acquire);
            c.next_ns = start + ((pts - start).div_euclid(self.every_ns) + 1) * self.every_ns;
            Beat::Key
        } else {
            Beat::Frame
        };
        c.slot = slot;
        c.beat = beat;
        beat
    }
}

/// A stream's own keyframe beat (not a multitrack stream's): whether the frame at `pts` is a
/// keyframe, given when the next one is due (`i64::MIN`: none made yet). `Some` with when the one
/// after it is due: a whole number of intervals `every` after the first keyframe, past `pts`
/// (intervals no frame came in are skipped).
fn own_key(next: i64, pts: i64, every: i64) -> Option<i64> {
    if pts < next {
        return None;
    }
    let after = if next == i64::MIN { pts } else { next };
    let skipped = (pts - after).div_euclid(every);
    Some(after + (skipped + 1) * every)
}

/// What encodes a canvas's pictures.
enum Engine {
    /// The platform's encoder, fed on the GPU: VideoToolbox on macOS (the media engine, or
    /// Apple's software encoder for the software choice), the graphics card's on Windows.
    /// `transfer` copies the compositor's frames into the encoder's pictures and keeps the last.
    Platform { encoder: VideoEncoder, transfer: Mutex<pictures::Copier> },
    /// A software encoder fed from memory on a thread of its own (SVT-AV1; Microsoft's H.264 on
    /// Windows).
    Memory(MemoryEncoder),
}

/// A software encoder that takes its pictures from memory.
enum Soft {
    Av1(lightair_encode::software::av1::Encoder),
    #[cfg(windows)]
    H264(lightair_encode::windows::SoftwareH264),
}

impl Soft {
    fn encode(
        &self,
        frame: lightair_encode::software::vp9::Frame<'_>,
        pts: i64,
        key: bool,
    ) -> Result<(), lightair_encode::Error> {
        match self {
            Soft::Av1(e) => e.encode(frame, pts, key),
            #[cfg(windows)]
            Soft::H264(e) => e.encode(frame, pts, key),
        }
    }

    fn encoder(&self) -> &dyn lightair_encode::VideoEncode {
        match self {
            Soft::Av1(e) => e,
            #[cfg(windows)]
            Soft::H264(e) => e,
        }
    }
}

/// A software encoder's side on the canvas's thread: each frame copied (and scaled) into memory
/// there, then encoded on the encoder's own thread, so a slow encode never holds up the canvas.
struct MemoryEncoder {
    soft: Arc<Soft>,
    copy: Mutex<(pictures::TapCopier, Option<pictures::TapPicture>)>,
    tx: Mutex<Option<Sender<(pictures::TapPicture, i64, bool)>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// The pictures a software encoder is copied: BGRA on macOS (converted on the processor), NV12 in
/// the output's colour on Windows (converted on the GPU).
#[cfg(target_os = "macos")]
fn memory_format(_color: Color) -> TapFormat {
    TapFormat::Bgra
}
#[cfg(windows)]
fn memory_format(color: Color) -> TapFormat {
    TapFormat::Nv12(color)
}

impl MemoryEncoder {
    fn open(soft: Soft, (w, h): (u32, u32), color: Color, skipped: Arc<AtomicU32>) -> Result<MemoryEncoder, String> {
        let copier = pictures::TapCopier::new(w, h, memory_format(color))?;
        let soft = Arc::new(soft);
        // two waiting: a keyframe's longer encode (up to ~90 ms for AV1 at 1080p) drops nothing
        // (Windows' copies: the last, two waiting and one being read, of the four it has)
        let (tx, rx) = bounded::<(pictures::TapPicture, i64, bool)>(2);
        let s = soft.clone();
        let thread = std::thread::Builder::new()
            .name("lightair-software-encoder".into())
            .spawn(move || {
                while let Ok((picture, pts, key)) = rx.recv() {
                    match picture.frame(|frame| s.encode(frame, pts, key)) {
                        Some(Ok(())) => {}
                        Some(Err(e)) => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                            tracing::debug!(%e, "own outputs: the software encoder refused a frame");
                        }
                        None => {
                            skipped.fetch_add(1, Ordering::Relaxed);
                            if key {
                                s.encoder().request_keyframe();
                            }
                        }
                    }
                }
                s.encoder().flush();
            })
            .map_err(|e| format!("Couldn't start the software encoder: {e}"))?;
        Ok(MemoryEncoder {
            soft,
            copy: Mutex::new((copier, None)),
            tx: Mutex::new(Some(tx)),
            thread: Mutex::new(Some(thread)),
        })
    }

    fn feed(&self, frame: Option<&Buffer>, pts: i64, key: bool) -> pictures::Fed {
        let picture = {
            let mut c = self.copy.lock();
            if let Some(src) = frame {
                match c.0.copy(src) {
                    Some(p) => c.1 = Some(p),
                    None => return pictures::Fed::NotCopied,
                }
            }
            match c.1.clone() {
                Some(p) => p,
                None => return pictures::Fed::NoPicture,
            }
        };
        let sent = match self.tx.lock().as_ref() {
            Some(tx) => tx.try_send((picture, pts, key)).is_ok(),
            None => false,
        };
        if sent {
            pictures::Fed::Encoded(Ok(()))
        } else {
            // the encoder is behind: this frame goes, and a keyframe with the next one
            if key {
                self.soft.encoder().request_keyframe();
            }
            pictures::Fed::Encoded(Err(lightair_encode::Error::Unsupported("the software encoder is behind".into())))
        }
    }

    /// Its last pictures encoded and sent; it takes no more.
    fn finish(&self) {
        self.tx.lock().take();
        if let Some(t) = self.thread.lock().take() {
            let _ = t.join();
        }
    }
}

impl Engine {
    fn feed(&self, frame: Option<&Buffer>, pts: i64, key: bool) -> pictures::Fed {
        match self {
            Engine::Platform { encoder, transfer } => transfer.lock().feed(encoder, frame, pts, key),
            Engine::Memory(m) => m.feed(frame, pts, key),
        }
    }

    fn request_keyframe(&self) {
        match self {
            Engine::Platform { encoder, .. } => encoder.request_keyframe(),
            Engine::Memory(m) => m.soft.encoder().request_keyframe(),
        }
    }

    fn set_bitrate(&self, kbps: u32) {
        match self {
            Engine::Platform { encoder, .. } => encoder.set_bitrate(kbps),
            Engine::Memory(m) => m.soft.encoder().set_bitrate(kbps),
        }
    }

    fn flush(&self) {
        match self {
            Engine::Platform { encoder, .. } => encoder.flush(),
            Engine::Memory(m) => m.finish(),
        }
    }

    fn packets(&self) -> u64 {
        match self {
            Engine::Platform { encoder, .. } => encoder.packets(),
            Engine::Memory(m) => m.soft.encoder().packets(),
        }
    }

    fn using_hardware(&self) -> bool {
        match self {
            Engine::Platform { encoder, .. } => encoder.using_hardware(),
            Engine::Memory(_) => false,
        }
    }
}

/// SVT-AV1's preset for a live encode of this many pixels a second: as good as keeps up on a
/// few cores (10 up to 1080p30, faster above).
fn av1_speed(settings: &VideoSettings) -> u8 {
    let fps = settings.fps_num.max(1) as f64 / settings.fps_den.max(1) as f64;
    let rate = settings.width as f64 * settings.height as f64 * fps;
    if rate <= 1920.0 * 1080.0 * 30.0 * 1.01 {
        10
    } else if rate <= 1920.0 * 1080.0 * 60.0 * 1.01 {
        12
    } else {
        13
    }
}

/// Opens the encoder for `settings`: a software one when `software` (Apple's H.264 encoder
/// through VideoToolbox on macOS; SVT-AV1, or Microsoft's H.264 on Windows, from memory), else
/// the platform's, falling back to software H.264 or AV1 when no hardware encoder takes the
/// settings.
fn open_engine(
    mut settings: VideoSettings,
    software: bool,
    cbr: bool,
    maker: u32,
    fast_scale: bool,
    sink: impl Fn() -> lightair_encode::encoder::VideoSink,
    skipped: &Arc<AtomicU32>,
) -> Result<Engine, lightair_encode::Error> {
    let soft_codec = matches!(settings.codec, VideoCodec::H264 | VideoCodec::Av1);
    let color = settings.color;
    if !software || !soft_codec {
        match pictures::open_encoder(settings.clone(), cbr, maker, sink()) {
            Ok(encoder) => {
                return Ok(Engine::Platform {
                    encoder,
                    transfer: Mutex::new(pictures::Copier::new(fast_scale, &color)),
                });
            }
            Err(e) if soft_codec && settings.hardware == Hardware::Prefer => {
                tracing::warn!(%e, codec = settings.codec.name(), "own outputs: no hardware encoder took it; encoding in software");
            }
            Err(e) => return Err(e),
        }
    }
    let size = (settings.width, settings.height);
    let soft = match settings.codec {
        VideoCodec::Av1 => {
            let options = lightair_encode::software::av1::Options { speed: av1_speed(&settings), ..Default::default() };
            Soft::Av1(lightair_encode::software::av1::Encoder::new(settings, options, sink())?)
        }
        #[cfg(target_os = "macos")]
        _ => {
            // Apple's software encoder through VideoToolbox, fed like the media engine
            settings.hardware = Hardware::Never;
            let encoder = pictures::open_encoder(settings, cbr, 0, sink())?;
            return Ok(Engine::Platform { encoder, transfer: Mutex::new(pictures::Copier::new(fast_scale, &color)) });
        }
        #[cfg(windows)]
        _ => {
            settings.hardware = Hardware::Never;
            Soft::H264(lightair_encode::windows::SoftwareH264::new(settings, sink())?)
        }
    };
    MemoryEncoder::open(soft, size, color, skipped.clone())
        .map(Engine::Memory)
        .map_err(lightair_encode::Error::Unsupported)
}

/// The picture a part was last given, and the one last encoded with its place.
#[derive(Default)]
struct LastPictures {
    given: Option<Buffer>,
    encoded: Option<(Buffer, i64)>,
}

// SAFETY: CoreVideo's buffers are reference counted thread-safely; these are only told apart.
#[cfg(target_os = "macos")]
unsafe impl Send for LastPictures {}

/// A part's picture that stays the same is encoded at least once in this many frames.
const STILL_PART: i64 = 4;

/// Whether two buffers, both held, are one: the same picture handed over again.
fn same_picture(a: &Buffer, b: &Buffer) -> bool {
    #[cfg(target_os = "macos")]
    return std::ptr::eq(&**a, &**b);
    #[cfg(windows)]
    return Arc::ptr_eq(a, b);
}

impl VideoPipe {
    fn open(
        key: VideoKey,
        canvas: Id,
        settings: VideoSettings,
        gop: Option<(Arc<Gop>, usize)>,
        rank: Rank,
    ) -> Result<Arc<VideoPipe>, String> {
        let fast_scale = key.fast_scale;
        let seat = SHARE.sit(rank, u64::from(key.width) * u64::from(key.height), holds(key.reorder));
        let came = seat.clone();
        let subs: Subs = Arc::default();
        let skipped = Arc::new(AtomicU32::new(0));
        let format: Arc<Mutex<Option<Arc<VideoFormat>>>> = Arc::default();
        let out_ns = Arc::new(AtomicI64::new(i64::MIN));
        let (s, k, o) = (subs.clone(), skipped.clone(), out_ns.clone());
        let sink = move |out: VideoOutput| {
            came.came();
            match out {
                VideoOutput::Packet(p) => {
                    let fmt = match p.format {
                        Some(new) => {
                            *format.lock() = Some(new.clone());
                            new
                        }
                        None => match format.lock().clone() {
                            Some(f) => f,
                            None => return,
                        },
                    };
                    let pkt = Arc::new(Pkt { data: p.data, pts: p.pts_ns, dts: p.dts_ns, key: p.keyframe });
                    let subs = s.lock();
                    o.fetch_max(p.pts_ns, Ordering::AcqRel);
                    for (_, sink) in subs.iter() {
                        sink.video(&pkt, &fmt);
                    }
                }
                VideoOutput::Dropped { .. } => {
                    k.fetch_add(1, Ordering::Relaxed);
                }
                VideoOutput::Failed(e) => tracing::warn!(%e, "own outputs: a picture wasn't encoded"),
            }
        };
        let sink = Arc::new(Mutex::new(sink));
        let make_sink = || -> lightair_encode::encoder::VideoSink {
            let sink = sink.clone();
            Box::new(move |out| (sink.lock())(out))
        };
        let name = settings.codec.name();
        let encoder = open_engine(settings, key.software, key.cbr, key.maker, fast_scale, make_sink, &skipped)
            .map_err(|e| format!("Couldn't open the {name} encoder ({e})."))?;
        // (ProRes has an engine of its own, and software none)
        if !encoder.using_hardware() || matches!(key.codec, VideoCodec::ProRes(_)) {
            SHARE.leave(&seat);
        }
        tracing::info!(%canvas, codec = name, width = key.width, height = key.height, kbps = key.kbps,
            hardware = encoder.using_hardware(), "own outputs: video encoder open");
        Ok(Arc::new(VideoPipe {
            seat,
            last: Mutex::default(),
            canvas: Mutex::new(canvas),
            encoder,
            subs,
            skipped,
            fed: AtomicU64::new(0),
            gop,
            next_key_ns: AtomicI64::new(i64::MIN),
            key_fed_ns: AtomicI64::new(i64::MIN),
            out_ns,
            wants: Mutex::new(Vec::new()),
            now_kbps: AtomicU32::new(key.kbps),
            set_kbps: AtomicU32::new(key.kbps),
            key,
        }))
    }

    /// Encodes `frame` (`None`: the last one again) as canvas frame `slot`, shown at `pts`.
    fn push(&self, frame: Option<&Buffer>, slot: i64, pts: i64) {
        if slot.rem_euclid(self.key.divisor as i64) != 0 {
            return;
        }
        // a raw recording's part whose picture hasn't changed (a screen standing still, pages painted
        // 30 times a second): the file shows the last one on, and the media engine has room for others.
        // Never for longer than the lowest rate a part may be kept at, so the file ends where the show did
        let part = self.seat.rank() == Rank::Part;
        if part {
            let mut last = self.last.lock();
            if let Some(f) = frame {
                last.given = Some(f.clone());
            }
            if let (Some(now), Some((was, at))) = (&last.given, &last.encoded)
                && same_picture(now, was)
                && (1..STILL_PART).contains(&(slot - at))
            {
                return;
            }
        }
        // (a repeated picture counts like any other: it's encoded again)
        if !SHARE.goes(&self.seat, slot, now_ns()) {
            // a part's lower rate is its own to say (`parts_keep_one_in`); a video's loss is counted
            if self.seat.rank() == Rank::Video {
                self.skipped.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        // an HDR encoder: the canvas's float frame drawn with this one (none, as under a privacy
        // cut: the SDR picture, converted up)
        let hdr = if is_hdr_color(&self.key.color) { frame.and_then(crate::program::hdr_of) } else { None };
        if is_hdr_color(&self.key.color) && frame.is_some() && hdr.is_none() {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::info!("own outputs: an HDR encoder was given no float frame; the SDR picture is encoded");
            }
        }
        let frame = hdr.as_ref().or(frame);
        // a multitrack stream's track: its keyframes where the stream's other tracks have theirs
        let key = match &self.gop {
            Some((gop, canvas)) => match gop.beat(*canvas, slot, pts) {
                Beat::Wait => return,
                Beat::Key => true,
                Beat::Frame => false,
            },
            // every keyframe interval from the first keyframe on the program clock, not the
            // encoder's own count: the first interval as long as the others (a platform checking
            // the interval sees the same one throughout)
            None => {
                // decided under the outputs' lock, as an output joining asks for one: either it
                // sees this keyframe coming, or this keyframe answers its asking
                let _subs = self.subs.lock();
                let every = self.key.keyint_ms.max(100) as i64 * 1_000_000;
                let was = self.next_key_ns.load(Ordering::Acquire);
                match own_key(was, pts, every) {
                    Some(next) => {
                        // a keyframe asked for meanwhile (the beat restarted): this one answers
                        // it, and the beat starts again here
                        if self.next_key_ns.compare_exchange(was, next, Ordering::AcqRel, Ordering::Acquire).is_err() {
                            self.next_key_ns.store(pts + every, Ordering::Release);
                        }
                        // marked before it's fed: an output joining meanwhile gets this one (a
                        // picture that isn't encoded asks the encoder for a keyframe with the next)
                        self.key_fed_ns.fetch_max(pts, Ordering::AcqRel);
                        true
                    }
                    None => false,
                }
            }
        };
        match self.encoder.feed(frame, pts, key) {
            pictures::Fed::NotCopied => {
                self.skipped.fetch_add(1, Ordering::Relaxed);
                if key {
                    self.encoder.request_keyframe();
                }
            }
            pictures::Fed::NoPicture => {
                if key {
                    self.encoder.request_keyframe();
                }
            }
            pictures::Fed::Encoded(result) => {
                self.fed.fetch_add(1, Ordering::Relaxed);
                self.seat.fed();
                if part {
                    let mut last = self.last.lock();
                    last.encoded = last.given.clone().map(|b| (b, slot));
                }
                if let Err(e) = result {
                    self.seat.came();
                    self.skipped.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(%e, "own outputs: frame refused");
                }
            }
        }
    }

    /// Adds an output; the next picture is a keyframe, so it can start at once.
    fn subscribe(&self, sink: Arc<dyn Sink>) -> u64 {
        let id = next_id();
        self.subscribe_as(id, sink);
        id
    }

    /// [`VideoPipe::subscribe`] under the output's id `id` (an output on several encoders). A
    /// keyframe already in the encoder (an output joining as the pipe starts) reaches it first:
    /// none is asked for then, or the output would start with two a frame apart.
    fn subscribe_as(&self, id: u64, sink: Arc<dyn Sink>) {
        let mut subs = self.subs.lock();
        subs.push((id, sink));
        let coming =
            self.gop.is_none() && self.key_fed_ns.load(Ordering::Acquire) > self.out_ns.load(Ordering::Acquire);
        if !coming {
            self.ask_keyframe();
        }
    }

    fn unsubscribe(&self, id: u64) {
        self.subs.lock().retain(|(s, _)| *s != id);
        let mut wants = self.wants.lock();
        if wants.iter().any(|(s, _)| *s == id) {
            wants.retain(|(s, _)| *s != id);
            self.run_at(&wants);
        }
    }

    /// Output `id`'s connection can carry `kbps` now (adaptive bitrate): the encoder runs at
    /// the lowest any of its outputs asks for, so one encoder shared by several destinations
    /// follows the slowest connection.
    fn want(&self, id: u64, kbps: u32) {
        let mut wants = self.wants.lock();
        match wants.iter_mut().find(|(s, _)| *s == id) {
            Some(w) => w.1 = kbps,
            None => wants.push((id, kbps)),
        }
        self.run_at(&wants);
    }

    /// Sets the encoder to the lowest of `wants` (the set bitrate when none asks).
    fn run_at(&self, wants: &[(u64, u32)]) {
        let kbps = wants.iter().map(|(_, k)| *k).min().unwrap_or(self.set_kbps.load(Ordering::Acquire));
        if self.now_kbps.swap(kbps, Ordering::AcqRel) != kbps {
            self.encoder.set_bitrate(kbps);
        }
    }

    /// A new set bitrate while it runs: the encoder changes rate without a keyframe (lower when
    /// an output's connection asks less).
    fn set_bitrate(&self, kbps: u32) {
        self.set_kbps.store(kbps, Ordering::Release);
        self.run_at(&self.wants.lock());
    }

    /// Whether it encodes with `key`'s settings, its set bitrate as it is now.
    fn matches(&self, key: &VideoKey) -> bool {
        VideoKey { kbps: self.set_kbps.load(Ordering::Acquire), ..self.key.clone() } == *key
    }

    /// A keyframe soon: on every track at once when it's a multitrack stream's. Otherwise the
    /// next frame, and the beat starts again from it, so an output that joins (or a stream that
    /// reconnects) sees its first interval as long as the others; outputs already running see one
    /// short interval, not two (the old beat's next keyframe soon after).
    fn ask_keyframe(&self) {
        match &self.gop {
            Some((gop, _)) => {
                gop.asked.fetch_add(1, Ordering::AcqRel);
            }
            None => self.next_key_ns.store(i64::MIN, Ordering::Release),
        }
    }

    /// A keyframe on the first picture at `at` or after, and the beat starts again from it (a
    /// recording's encoder: not a multitrack stream's).
    fn key_from(&self, at: i64) {
        let _subs = self.subs.lock();
        self.next_key_ns.store(at, Ordering::Release);
    }

    fn others(&self, id: u64) -> usize {
        self.subs.lock().iter().filter(|(s, _)| *s != id).count()
    }
}

impl Drop for VideoPipe {
    fn drop(&mut self) {
        SHARE.leave(&self.seat);
    }
}

// ---------------------------------------------------------------- the canvases' frames

/// What takes a canvas's frames on the canvas's thread: a video encoder or a tap.
trait Consumer: Send + Sync {
    /// `frame` (`None`: the last one again) as canvas frame `slot`, shown at `pts`. Never blocks.
    fn push(&self, frame: Option<&Buffer>, slot: i64, pts: i64);

    /// Before the canvas's other encoders: what's live never waits for a file's encoder.
    fn first(&self) -> bool {
        false
    }
}

impl Consumer for VideoPipe {
    fn first(&self) -> bool {
        self.seat.rank() == Rank::Live
    }

    fn push(&self, frame: Option<&Buffer>, slot: i64, pts: i64) {
        VideoPipe::push(self, frame, slot, pts);
    }
}

type Consumers = Arc<Mutex<Vec<Arc<dyn Consumer>>>>;

/// A canvas whose compositor feeds encoders or taps: its frames go to a thread of its own.
struct CanvasFeed {
    /// (each with when it was made, and the captured source a raw take records with it)
    tx: Sender<(Frame, i64, Option<Id>)>,
    pipes: Consumers,
    /// Frames dropped because the encoders were behind.
    dropped: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl CanvasFeed {
    /// Stops the feed's thread (never call with [`FEEDS`] held: the compositor may be handing a
    /// frame over).
    fn stop(mut self) {
        drop(self.tx);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

static FEEDS: Mutex<Option<HashMap<Id, CanvasFeed>>> = Mutex::new(None);

/// The compositor's thread: `canvas`'s newest finished frame, for its encoders. Cheap: the frame
/// is queued for the canvas's own thread (or dropped when that's behind).
pub fn frame(canvas: Id, buffer: &Buffer) {
    frame_at(canvas, buffer, stamp(), None);
}

/// [`frame`], made at `at_ns`; `source`: the captured source a raw take records with it, which is
/// told where it went ([`crate::take_views::placed`]).
pub fn frame_at(canvas: Id, buffer: &Buffer, at_ns: i64, source: Option<Id>) {
    let feeds = FEEDS.lock();
    let Some(feed) = feeds.as_ref().and_then(|f| f.get(&canvas)) else { return };
    if let Err(TrySendError::Full(_)) = feed.tx.try_send((Frame(buffer.clone()), at_ns, source)) {
        feed.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// Whether `canvas`'s compositor has to draw for Lightair's own outputs.
pub fn uses(canvas: Id) -> bool {
    FEEDS.lock().as_ref().is_some_and(|f| f.contains_key(&canvas))
}

/// Whether anything takes any canvas's or scene's frames. Any thread.
pub fn any() -> bool {
    FEEDS.lock().as_ref().is_some_and(|f| !f.is_empty())
}

/// Frames `canvas`'s encoders couldn't take.
fn dropped_of(canvas: Id) -> u32 {
    FEEDS.lock().as_ref().and_then(|f| f.get(&canvas)).map_or(0, |f| f.dropped.load(Ordering::Relaxed))
}

fn add_to_feed(canvas: Id, consumer: Arc<dyn Consumer>, fps: (u32, u32)) {
    let mut feeds = FEEDS.lock();
    let feeds = feeds.get_or_insert_with(HashMap::new);
    if let Some(feed) = feeds.get(&canvas) {
        feed.pipes.lock().push(consumer);
        return;
    }
    let (tx, rx) = bounded(QUEUED_FRAMES);
    let pipes: Consumers = Arc::new(Mutex::new(vec![consumer]));
    let dropped = Arc::new(AtomicU32::new(0));
    let (p, d) = (pipes.clone(), dropped.clone());
    let thread = std::thread::Builder::new()
        .name("lightair-encode".into())
        .spawn(move || run_canvas(rx, p, fps, d))
        .map_err(|e| tracing::error!(%e, "own outputs: no encoding thread"))
        .ok();
    feeds.insert(canvas, CanvasFeed { tx, pipes, dropped, thread });
}

/// Takes `consumer` off whichever canvas it's on; the canvas's thread stops with its last one.
fn remove_from_feed(consumer: &Arc<dyn Consumer>) {
    let gone = {
        let mut feeds = FEEDS.lock();
        let Some(map) = feeds.as_mut() else { return };
        let mut emptied = None;
        for (canvas, feed) in map.iter() {
            let mut pipes = feed.pipes.lock();
            let before = pipes.len();
            pipes.retain(|p| !std::ptr::addr_eq(Arc::as_ptr(p), Arc::as_ptr(consumer)));
            if pipes.len() != before {
                if pipes.is_empty() {
                    emptied = Some(*canvas);
                }
                break;
            }
        }
        emptied.and_then(|c| map.remove(&c))
    };
    // joined outside the lock: the compositor may be handing a frame over
    if let Some(feed) = gone {
        feed.stop();
    }
}

/// Engine thread: what takes canvas `from`'s frames takes canvas `to`'s from now on (the
/// primary canvas's output handed to another canvas: another workspace opened).
pub fn canvas_moved(from: Id, to: Id) {
    if from == to {
        return;
    }
    let merged = with(|st| {
        for p in &st.videos {
            let mut c = p.canvas.lock();
            if *c == from {
                *c = to;
            }
        }
        let mut feeds = FEEDS.lock();
        let map = feeds.as_mut()?;
        let feed = map.remove(&from)?;
        match map.get(&to) {
            Some(there) => {
                there.pipes.lock().append(&mut feed.pipes.lock());
                Some(feed)
            }
            None => {
                map.insert(to, feed);
                None
            }
        }
    });
    if let Some(feed) = merged {
        feed.stop();
    }
    tracing::info!(%from, %to, "own outputs: the primary canvas's outputs follow it");
}

/// Where a canvas's frames go on the clock's own frame grid, so canvases of one rate give the
/// frames of one moment the very same time.
pub struct Grid {
    num: i128,
    den: i128,
    frame_ns: i64,
    /// The first frame's place on the grid, and the last one's from there.
    origin: Option<i128>,
    last: i64,
    /// Times frames began to come late (each then goes in the place it missed), and whether they do.
    late: u32,
    behind: bool,
}

impl Grid {
    pub fn new(fps: (u32, u32)) -> Grid {
        let (num, den) = (fps.0.max(1) as i128, fps.1.max(1) as i128);
        let frame_ns = (den * 1_000_000_000 / num) as i64;
        Grid { num, den, frame_ns, origin: None, last: -1, late: 0, behind: false }
    }

    fn time(&self, origin: i128, slot: i64) -> i64 {
        ((origin + slot as i128) * self.den * 1_000_000_000 / self.num) as i64
    }

    fn slot_of(&self, origin: i128, t: i64) -> i64 {
        ((t - self.time(origin, 0)) as f64 / self.frame_ns as f64).round() as i64
    }

    /// The place of a frame made at `t`: its number on the clock's grid (tracks taking every nth
    /// frame take the same ones), and its time. `None`: there's no room for it (a faster canvas).
    pub fn place(&mut self, t: i64) -> Option<(i64, i64)> {
        let first = (t as i128 * self.num).div_euclid(self.den * 1_000_000_000);
        let o = *self.origin.get_or_insert(first);
        let mut slot = self.slot_of(o, t);
        // (one hitch leaves every frame after it a place behind: counted, and said, once)
        let was = std::mem::take(&mut self.behind);
        if slot == self.last + 2 && self.last >= 0 {
            // handed over more than half a frame late (a hitch in the compositor): the
            // slot it missed, not a hole in the file a frame long
            self.late += u32::from(!was);
            self.behind = true;
            slot = self.last + 1;
        } else if slot <= self.last {
            // two frames in one slot (a faster canvas): the next slot, unless
            // that runs ahead of the frame's time
            if self.time(o, self.last + 1) - t > self.frame_ns * 3 / 2 {
                return None;
            }
            slot = self.last + 1;
        }
        self.last = slot;
        Some(((o + slot as i128) as i64, self.time(o, slot)))
    }

    /// The place at `t` for the last frame again, when none came (`None`: it has one, or there's
    /// been no frame yet).
    fn again(&mut self, t: i64) -> Option<(i64, i64)> {
        let o = self.origin?;
        let slot = self.slot_of(o, t);
        if slot <= self.last {
            return None;
        }
        self.last = slot;
        Some(((o + slot as i128) as i64, self.time(o, slot)))
    }
}

/// A canvas's thread: each frame placed on the canvas's frame grid (from the first frame's
/// time, at the canvas's rate) and encoded; the last frame repeated while none comes.
fn run_canvas(rx: Receiver<(Frame, i64, Option<Id>)>, pipes: Consumers, fps: (u32, u32), dropped: Arc<AtomicU32>) {
    let mut grid = Grid::new(fps);
    let period = Duration::from_nanos(grid.frame_ns.max(1) as u64);
    let mut fresh = Instant::now();
    // frames that took the encoders longer than a frame, said every few seconds
    let (mut slow, mut slowest, mut said, mut said_dropped) = (0u32, Duration::ZERO, Instant::now(), 0u32);
    loop {
        match rx.recv_timeout(period) {
            Ok((frame, t, source)) => {
                let Some((place, pts)) = grid.place(t) else { continue };
                if let Some(source) = source {
                    crate::take_views::placed(source, t, pts);
                }
                fresh = Instant::now();
                let pipes = pipes.lock().clone();
                let began = Instant::now();
                for first in [true, false] {
                    for p in pipes.iter().filter(|p| p.first() == first) {
                        p.push(Some(&frame.0), place, pts);
                    }
                }
                let took = began.elapsed();
                if took > period {
                    slow += 1;
                    slowest = slowest.max(took);
                }
                if said.elapsed() >= Duration::from_secs(5) {
                    let d = dropped.load(Ordering::Relaxed);
                    if slow > 0 || d != said_dropped {
                        tracing::info!(
                            slow,
                            slowest_ms = slowest.as_secs_f64() * 1000.0,
                            dropped = d - said_dropped,
                            late = grid.late,
                            encoders = pipes.len(),
                            "own outputs: a canvas's encoders fell behind"
                        );
                    }
                    (slow, slowest, said, said_dropped, grid.late) = (0, Duration::ZERO, Instant::now(), d, 0);
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if fresh.elapsed() < STALE {
                    continue;
                }
                let Some((place, pts)) = grid.again(now_ns()) else { continue };
                let pipes = pipes.lock().clone();
                for p in &pipes {
                    p.push(None, place, pts);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

// ---------------------------------------------------------------- taps: frames as pictures

/// A tap's copying side: the platform's copier and the last copy (sent again while no new frame
/// comes).
struct TapCopy {
    copier: pictures::TapCopier,
    last: Option<pictures::TapPicture>,
    last_pts: Option<i64>,
    /// The size asked for when the tap was made, and the size copied now.
    base: (u32, u32),
    size: (u32, u32),
    format: TapFormat,
}

/// What a tap's receiver asks of it, from any thread (the virtual camera's watch): nothing copied
/// while `paused`, and pictures of `size` (`None`: the tap's own).
#[derive(Default)]
pub(crate) struct TapControl {
    pub paused: AtomicBool,
    pub size: Mutex<Option<(u32, u32)>>,
}

/// A picture size made even and at least 2 by 2, as the copiers take it.
fn even((w, h): (u32, u32)) -> (u32, u32) {
    (w.max(2) & !1, h.max(2) & !1)
}

/// A canvas's frames taken unencoded (the virtual camera, NDI): copied on the canvas's thread,
/// sent on the tap's own, so a slow receiver never holds up the canvas's encoders.
struct Tap {
    copy: Mutex<TapCopy>,
    /// Pictures closer together than this are left out (a receiver slower than the canvas).
    min_gap_ns: i64,
    tx: Mutex<Option<Sender<(pictures::TapPicture, i64)>>>,
    /// Pictures the receiver wasn't ready for.
    skipped: AtomicU32,
    control: Option<Arc<TapControl>>,
}

impl Consumer for Tap {
    fn push(&self, frame: Option<&Buffer>, _slot: i64, pts: i64) {
        let picture = {
            let mut c = self.copy.lock();
            if let Some(control) = &self.control {
                if control.paused.load(Ordering::Relaxed) {
                    c.last = None;
                    return;
                }
                let size = even(control.size.lock().unwrap_or(c.base));
                if size != c.size {
                    match pictures::TapCopier::new(size.0, size.1, c.format) {
                        Ok(copier) => {
                            tracing::info!(width = size.0, height = size.1, "own outputs: a tap's pictures resized");
                            c.copier = copier;
                            c.last = None;
                        }
                        Err(e) => tracing::warn!(%e, "own outputs: a tap's pictures couldn't be resized"),
                    }
                    c.size = size;
                }
            }
            if c.last_pts.is_some_and(|last| pts - last < self.min_gap_ns) {
                return;
            }
            if let Some(src) = frame {
                let Some(copy) = c.copier.copy(src) else {
                    self.skipped.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                c.last = Some(copy);
            }
            let Some(last) = c.last.clone() else { return };
            c.last_pts = Some(pts);
            last
        };
        if let Some(tx) = self.tx.lock().as_ref()
            && let Err(TrySendError::Full(_)) = tx.try_send((picture, pts))
        {
            self.skipped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

struct TapEntry {
    tap: Arc<Tap>,
    thread: Option<JoinHandle<()>>,
}

static TAPS: Mutex<Option<HashMap<u64, TapEntry>>> = Mutex::new(None);

/// Takes `canvas`'s frames as pictures from now on: each copied at `size` (`None`: the canvas's
/// own), at most `max_fps` a second (`None`: every frame), and given to `f` on a thread of the
/// tap's own; the last picture again while the compositor hands nothing over. Returns the tap,
/// for [`remove_tap`]. Engine thread.
pub fn add_tap(canvas: Id, size: Option<(u32, u32)>, max_fps: Option<u32>, f: TapFn) -> Result<u64, String> {
    let shape = canvas_shape(canvas).ok_or_else(|| "The canvas isn't ready yet.".to_string())?;
    add_tap_on(canvas, shape, size, max_fps, TapFormat::Bgra, None, f)
}

/// [`add_tap`] on the frames handed over under `feed` (a canvas, or a scene drawn for an
/// output), whose pictures are `shape` (width, height, frame rate), in `format`.
fn add_tap_on(
    feed: Id,
    (cw, ch, num, den): (u32, u32, u32, u32),
    size: Option<(u32, u32)>,
    max_fps: Option<u32>,
    format: TapFormat,
    control: Option<Arc<TapControl>>,
    mut f: TapFn,
) -> Result<u64, String> {
    let (w, h) = even(size.unwrap_or((cw, ch)));
    let copier = pictures::TapCopier::new(w, h, format)?;
    let (tx, rx) = bounded::<(pictures::TapPicture, i64)>(1);
    let thread = std::thread::Builder::new()
        .name("lightair-tap".into())
        .spawn(move || {
            while let Ok((picture, pts)) = rx.recv() {
                picture.give(&mut f, pts);
            }
        })
        .map_err(|e| format!("Couldn't start sending pictures: {e}"))?;
    let min_gap_ns = max_fps.filter(|f| *f > 0).map_or(0, |f| 1_000_000_000 / f as i64 * 9 / 10);
    let tap = Arc::new(Tap {
        copy: Mutex::new(TapCopy { copier, last: None, last_pts: None, base: (w, h), size: (w, h), format }),
        min_gap_ns,
        tx: Mutex::new(Some(tx)),
        skipped: AtomicU32::new(0),
        control,
    });
    let id = next_id();
    add_to_feed(feed, tap.clone(), (num, den));
    TAPS.lock().get_or_insert_with(HashMap::new).insert(id, TapEntry { tap, thread: Some(thread) });
    tracing::info!(%feed, width = w, height = h, "own outputs: pictures taken from the compositor");
    Ok(id)
}

/// Stops tap `id`: once this returns, its function isn't called again (and has been dropped).
/// Engine thread.
pub fn remove_tap(id: u64) {
    let Some(mut entry) = TAPS.lock().as_mut().and_then(|t| t.remove(&id)) else { return };
    remove_from_feed(&(entry.tap.clone() as Arc<dyn Consumer>));
    entry.tap.tx.lock().take();
    if let Some(t) = entry.thread.take() {
        let _ = t.join();
    }
    let skipped = entry.tap.skipped.load(Ordering::Relaxed);
    if skipped > 0 {
        tracing::debug!(skipped, "own outputs: pictures the receiver wasn't ready for");
    }
}

fn remove_all_taps() {
    let ids: Vec<u64> = TAPS.lock().as_ref().map(|t| t.keys().copied().collect()).unwrap_or_default();
    for id in ids {
        remove_tap(id);
    }
}

// ---------------------------------------------------------------- audio encoders

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AudioKey {
    /// The mix (0: Program).
    mix: usize,
    codec: AudioCodec,
    kbps: u32,
}

struct AudioSub {
    id: u64,
    track: usize,
    sink: Arc<dyn Sink>,
}

/// One mix encoded, and the outputs it feeds.
struct AudioPipe {
    key: AudioKey,
    encoder: Mutex<AudioEncoder>,
    format: AudioFormat,
    subs: Mutex<Vec<AudioSub>>,
    packets: AtomicU64,
    connected: AtomicBool,
    /// The mixer's tap on the mix.
    tap: Mutex<Option<crate::audio_host::MixTap>>,
}

impl AudioPipe {
    fn open(key: AudioKey) -> Result<Arc<AudioPipe>, String> {
        let settings = AudioSettings {
            codec: key.codec,
            sample_rate: sound_rate(key.codec),
            channels: CHANNELS,
            bitrate_kbps: key.kbps,
            bits_per_sample: 16,
        };
        let encoder = AudioEncoder::new(settings)
            .map_err(|e| format!("Couldn't open the {} encoder ({e}).", key.codec.name()))?;
        let format = encoder.format().clone();
        let pipe = Arc::new(AudioPipe {
            key,
            encoder: Mutex::new(encoder),
            format,
            subs: Mutex::new(Vec::new()),
            packets: AtomicU64::new(0),
            connected: AtomicBool::new(false),
            tap: Mutex::new(None),
        });
        // the mixer's own blocks, straight from the audio engine
        let weak = Arc::downgrade(&pipe);
        // the engine's rate, and a resampler to the encoder's rate where they differ (Opus at 44.1 kHz)
        let (engine, rate) = (crate::audio_host::engine_rate(), sound_rate(key.codec));
        let mut resample = (engine != rate).then(|| crate::devices::Resampler::new(CHANNELS as usize, engine, rate));
        let tap = crate::audio_host::tap_mix(key.mix, move |samples, ts| {
            let Some(pipe) = weak.upgrade() else { return };
            let samples = match resample.as_mut() {
                Some(r) => {
                    r.run(samples);
                    r.output()
                }
                None => samples,
            };
            let packets = match pipe.encoder.lock().encode(samples, ts as i64) {
                Ok(p) => p,
                Err(e) => {
                    tracing::debug!(%e, "own outputs: sound not encoded");
                    return;
                }
            };
            pipe.deliver(packets);
        });
        *pipe.tap.lock() = Some(tap);
        pipe.connected.store(true, Ordering::Release);
        Ok(pipe)
    }

    fn deliver(&self, packets: Vec<EncodedAudio>) {
        if packets.is_empty() {
            return;
        }
        self.packets.fetch_add(packets.len() as u64, Ordering::Relaxed);
        let subs = self.subs.lock();
        for p in packets {
            let pkt = Arc::new(Pkt { data: p.data, pts: p.pts_ns, dts: p.pts_ns, key: true });
            for s in subs.iter() {
                s.sink.audio(s.track, &pkt);
            }
        }
    }

    /// The format an output joining now writes: without the encoder's priming once it has
    /// started (the priming is long gone).
    fn format_now(&self) -> AudioFormat {
        if self.packets.load(Ordering::Relaxed) == 0 {
            return self.format.clone();
        }
        let f = &self.format;
        AudioFormat::new(f.codec, f.sample_rate, f.channels, f.bitrate_kbps, 0)
    }

    fn subscribe(&self, track: usize, sink: Arc<dyn Sink>, id: u64) {
        self.subs.lock().push(AudioSub { id, track, sink });
    }

    fn unsubscribe(&self, id: u64) {
        self.subs.lock().retain(|s| s.id != id);
    }

    fn others(&self, id: u64) -> usize {
        self.subs.lock().iter().filter(|s| s.id != id).count()
    }

    /// Stops taking the mix's sound and sends what the encoder still holds.
    fn close(&self) {
        let tap = self.tap.lock().take();
        // after this, the tap's thread calls into the pipe no more
        drop(tap);
        if self.connected.swap(false, Ordering::AcqRel) {
            let tail = self.encoder.lock().flush().unwrap_or_default();
            self.deliver(tail);
        }
    }
}

impl Drop for AudioPipe {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------- settings

/// The codec an encoder id (as workspaces store them) stands for (any H.264 encoder, x264
/// included, is VideoToolbox's here). AV1 (Windows, where the GPU has an AV1 encoder) is
/// sent over RTMP only, as Enhanced RTMP's `av01` (`can_stream`).
fn video_codec(id: &str) -> VideoCodec {
    let id = id.to_ascii_lowercase();
    if id.contains("prores") {
        VideoCodec::ProRes(ProRes::Standard)
    } else if id.contains("hevc") || id.contains("h265") {
        VideoCodec::Hevc { main10: false }
    } else if id.contains("av1") {
        VideoCodec::Av1
    } else {
        VideoCodec::H264
    }
}

/// ProRes's flavour as the encoder names it.
fn prores_of(f: ProResFlavour) -> ProRes {
    match f {
        ProResFlavour::Proxy => ProRes::Proxy,
        ProResFlavour::Lt => ProRes::Lt,
        ProResFlavour::Standard => ProRes::Standard,
        ProResFlavour::Hq => ProRes::Hq,
        ProResFlavour::P4444 => ProRes::P4444,
        ProResFlavour::P4444Xq => ProRes::P4444Xq,
    }
}

fn audio_codec(id: &str) -> AudioCodec {
    if id.to_ascii_lowercase().contains("opus") { AudioCodec::Opus } else { AudioCodec::Aac }
}

fn audio_kbps(codec: AudioCodec, kbps: u32) -> u32 {
    match codec {
        AudioCodec::Aac => kbps.clamp(64, 320),
        AudioCodec::Opus => kbps.clamp(32, 256),
        // the live outputs use only AAC and Opus; the other codecs are for files
        _ => kbps,
    }
}

fn file_container(c: Container) -> FileContainer {
    match c {
        Container::HybridMp4 => FileContainer::Mp4,
        Container::Mov => FileContainer::Mov,
        Container::Mkv => FileContainer::Mkv,
    }
}

/// A canvas's size and frame rate as its outputs take them.
fn canvas_shape(canvas: Id) -> Option<(u32, u32, u32, u32)> {
    if let Some(s) = crate::show::snapshot()
        && let Some(c) = s.workspace.canvas(canvas)
    {
        return Some(crate::program::shape_of(c));
    }
    crate::program::output_shape(canvas)
}

/// The track names: the program, then the mixes.
fn track_name(mix: usize) -> String {
    if mix == 0 { "Program".into() } else { format!("Mix {mix}") }
}

/// `folder/<prefix> <date and time>[ <label>].<ext>`, made unique.
fn stamped_path(folder: &Path, prefix: &str, label: Option<&str>, ext: &str) -> PathBuf {
    let when = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    let base = match label {
        Some(l) => format!("{prefix} {when} {l}"),
        None => format!("{prefix} {when}"),
    };
    let mut path = folder.join(format!("{base}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{base} ({n}).{ext}"));
        n += 1;
    }
    path
}

// ---------------------------------------------------------------- recordings

enum RecMsg {
    Video(Arc<Pkt>, Arc<VideoFormat>),
    Audio(usize, Arc<Pkt>),
    Marker(i64, String),
    Pause(bool, i64),
    /// A recording started held ([`hold`]) begins with the first keyframe at this time or after.
    Begin(i64),
    /// Nothing from this time on is written (the recording stops).
    End(i64),
    Split,
    Stop,
}

struct RecordingSink {
    tx: Sender<RecMsg>,
}

impl Sink for RecordingSink {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>) {
        let _ = self.tx.send(RecMsg::Video(packet.clone(), format.clone()));
    }
    fn audio(&self, track: usize, packet: &Arc<Pkt>) {
        let _ = self.tx.send(RecMsg::Audio(track, packet.clone()));
    }
}

/// A recording's file writer, on its own thread, so a slow disk never holds up an encoder.
struct Writer {
    key: OutputKey,
    container: FileContainer,
    folder: PathBuf,
    label: Option<String>,
    /// The file to open next.
    path: PathBuf,
    audio: Vec<(AudioFormat, String)>,
    split_ns: Option<i64>,
    /// Start a new file once this one holds this many bytes.
    split_bytes: Option<u64>,
    /// Packet bytes written to the current file.
    file_bytes: u64,
    video: Weak<VideoPipe>,
    bytes: Arc<AtomicU64>,
    /// Pictures written, over every file.
    frames: Arc<AtomicU64>,
    recorder: Option<Recorder>,
    /// Sound waiting for the first picture.
    held: VecDeque<(usize, Arc<Pkt>)>,
    /// Markers made before the first picture.
    markers: Vec<(i64, String)>,
    split: bool,
    /// Nothing from before this is written (a recording that began at a set moment).
    from: i64,
    /// Its pauses, each from and to when (the last may still go on). What comes after one has its time
    /// taken off.
    pauses: Vec<(i64, Option<i64>)>,
    /// Pictures from this time on wait for a keyframe.
    key_from: i64,
    want_key: bool,
    /// Nothing from this time on is written.
    end_at: i64,
    /// When its first picture is from (`i64::MIN`: none yet).
    first_ns: Arc<AtomicI64>,
    /// A raw recording's part: its status says when its own first picture is from. A video's says
    /// when the recording began, so it stands for the parts beside it (`OutputsRuntime::recording`).
    part: bool,
    /// Waiting for [`Held::begin`].
    waiting: bool,
    last_dts: Vec<i64>,
    failed: bool,
}

impl Writer {
    fn request_keyframe(&self) {
        if let Some(v) = self.video.upgrade() {
            v.encoder.request_keyframe();
        }
    }

    fn tracks(&self, video: &VideoFormat) -> Vec<TrackSpec> {
        let mut t = vec![TrackSpec::new(TrackFormat::Video(video.clone()))];
        for (f, name) in &self.audio {
            t.push(TrackSpec::new(TrackFormat::Audio(f.clone())).named(name.clone()));
        }
        t
    }

    fn open(&mut self, video: &VideoFormat) -> bool {
        let options = RecorderOptions { title: self.label.clone(), ..RecorderOptions::default() };
        match Recorder::create(&self.path, self.container, self.tracks(video), options) {
            Ok(mut r) => {
                for (at, title) in self.markers.drain(..) {
                    r.add_marker(at, title);
                }
                self.recorder = Some(r);
                self.last_dts = vec![i64::MIN; self.audio.len() + 1];
                self.file_bytes = 0;
                let path = self.path.clone();
                runtime().update(self.key, |s| {
                    if !matches!(s.state, OutputState::Active { .. }) {
                        s.state = OutputState::Active { since: Instant::now() };
                    }
                    s.path = Some(path);
                });
                true
            }
            Err(e) => {
                self.fail(format!("The recording couldn't start: {e}"));
                false
            }
        }
    }

    fn fail(&mut self, why: String) {
        tracing::error!(%why, "own outputs: recording failed");
        self.failed = true;
        if let Some(r) = self.recorder.take() {
            let _ = r.finish();
        }
        runtime().update(self.key, |s| s.state = OutputState::Failed(why));
    }

    fn write(&mut self, track: usize, p: &Pkt, layout: NalLayout) {
        let offset = self.paused_before(p.pts);
        let Some(r) = self.recorder.as_mut() else { return };
        let (mut pts, mut dts) = (p.pts - offset, p.dts - offset);
        // times after a pause may meet the ones before it: kept rising
        let last = self.last_dts[track];
        if dts <= last {
            dts = last + 1;
        }
        pts = pts.max(dts);
        self.last_dts[track] = dts;
        let packet = Packet { data: &p.data, layout, pts_ns: pts, dts_ns: dts, keyframe: p.key };
        match r.write(track, packet) {
            Ok(()) => {
                self.bytes.fetch_add(p.data.len() as u64, Ordering::Relaxed);
                self.file_bytes += p.data.len() as u64;
                if track == 0 {
                    self.frames.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(e) => {
                let why = match &e {
                    lightair_encode::Error::Io(io) if io.raw_os_error() == Some(libc::ENOSPC) => {
                        "The disk is full.".to_string()
                    }
                    _ => format!("The recording stopped: {e}"),
                };
                self.fail(why);
            }
        }
    }

    /// The time spent paused before `at`.
    fn paused_before(&self, at: i64) -> i64 {
        self.pauses.iter().take_while(|p| p.0 <= at).map(|&(a, b)| b.unwrap_or(at).min(at) - a).sum()
    }

    /// Whether what's from `at` isn't recorded: from before the beginning, after the end or in a pause.
    /// (By its own time, not when it comes: pictures are a moment in the encoders. None from before such
    /// a moment is made from one after it, as a keyframe comes there: [`VideoPipe::key_from`].)
    fn left_out(&self, at: i64) -> bool {
        at < self.from || at >= self.end_at || self.pauses.iter().any(|&(a, b)| at >= a && b.is_none_or(|b| at < b))
    }

    fn video(&mut self, p: Arc<Pkt>, format: Arc<VideoFormat>) {
        if self.failed || self.waiting || self.left_out(p.pts) {
            return;
        }
        if self.want_key && p.pts >= self.key_from {
            if !p.key {
                return;
            }
            self.want_key = false;
        }
        if self.recorder.is_none() {
            if !p.key || !self.open(&format) {
                return;
            }
            // (it began with this picture, not as its packet came out of the encoder)
            self.first_ns.store(p.pts, Ordering::Release);
            let began = if self.part || self.from == i64::MIN { p.pts } else { self.from };
            runtime().update(self.key, |s| {
                if let OutputState::Active { since } = &mut s.state {
                    *since = crate::clock::instant_of(began);
                }
            });
            let layout = if format.codec.is_nal() { NalLayout::LengthPrefixed } else { NalLayout::Raw };
            self.write(0, &p, layout);
            for (track, a) in std::mem::take(&mut self.held) {
                self.write(track + 1, &a, NalLayout::Raw);
            }
            return;
        }
        if self.split && p.key {
            self.rotate(&format);
            if self.failed {
                return;
            }
        }
        let layout = if format.codec.is_nal() { NalLayout::LengthPrefixed } else { NalLayout::Raw };
        self.write(0, &p, layout);
        if !self.split
            && let (Some(limit), Some(r)) = (self.split_ns, self.recorder.as_ref())
            && r.duration_ns() >= limit
        {
            self.split = true;
            self.request_keyframe();
        }
        // by size: the next keyframe ends the file (the sizes are as the packets add up)
        if !self.split && self.split_bytes.is_some_and(|limit| self.file_bytes >= limit) {
            self.split = true;
            self.request_keyframe();
        }
    }

    fn audio(&mut self, track: usize, p: Arc<Pkt>) {
        if self.failed || self.waiting || self.left_out(p.pts) {
            return;
        }
        if self.recorder.is_none() {
            self.held.push_back((track, p));
            while let (Some(first), Some(last)) = (self.held.front(), self.held.back()) {
                if last.1.pts - first.1.pts <= PREROLL_NS {
                    break;
                }
                self.held.pop_front();
            }
            return;
        }
        self.write(track + 1, &p, NalLayout::Raw);
    }

    /// Ends the file and goes on in a new one, from this keyframe.
    fn rotate(&mut self, format: &VideoFormat) {
        self.split = false;
        if let Some(r) = self.recorder.take()
            && let Err(e) = r.finish()
        {
            tracing::error!(%e, "own outputs: a split file didn't finish");
        }
        self.path = stamped_path(&self.folder, "Lightair", self.label.as_deref(), self.container.extension());
        if self.open(format) {
            runtime().update(self.key, |s| s.files += 1);
        }
    }

    fn marker(&mut self, at: i64, title: String) {
        let at = at - self.paused_before(at);
        match self.recorder.as_mut() {
            Some(r) => r.add_marker(at, title),
            None => self.markers.push((at, title)),
        }
    }

    fn pause(&mut self, pause: bool, at: i64) {
        match (pause, self.pauses.last_mut()) {
            (true, last) if last.as_ref().is_none_or(|p| p.1.is_some()) => self.pauses.push((at, None)),
            (false, Some(last)) if last.1.is_none() => {
                last.1 = Some(at.max(last.0));
                (self.want_key, self.key_from) = (true, at);
            }
            _ => {}
        }
    }

    /// A held recording begins at `at`: its encoder makes a keyframe there ([`VideoPipe::key_from`]).
    fn begin(&mut self, at: i64) {
        self.waiting = false;
        self.from = at;
        (self.want_key, self.key_from) = (true, at);
        // (told late: that keyframe may have gone by)
        if now_ns() > at {
            self.request_keyframe();
        }
    }

    fn finish(&mut self) {
        if let Some(r) = self.recorder.take() {
            match r.finish() {
                Ok(done) => {
                    tracing::info!(path = %done.path.display(), bytes = done.bytes, "own outputs: recording finished");
                    runtime().update(self.key, |s| {
                        s.bytes = done.bytes;
                        s.state = OutputState::Idle;
                    });
                    return;
                }
                Err(e) => {
                    runtime().update(self.key, |s| {
                        s.state = OutputState::Failed(format!("The recording didn't finish properly: {e}"))
                    });
                    return;
                }
            }
        }
        if !self.failed {
            runtime().update(self.key, |s| s.state = OutputState::Idle);
        }
    }

    fn run(mut self, rx: Receiver<RecMsg>) {
        while let Ok(msg) = rx.recv() {
            match msg {
                RecMsg::Video(p, f) => self.video(p, f),
                RecMsg::Audio(track, p) => self.audio(track, p),
                RecMsg::Marker(at, title) => self.marker(at, title),
                RecMsg::Pause(pause, at) => self.pause(pause, at),
                RecMsg::Begin(at) => self.begin(at),
                RecMsg::End(at) => self.end_at = at,
                RecMsg::Split => {
                    if self.recorder.is_some() {
                        self.split = true;
                        self.request_keyframe();
                    }
                }
                RecMsg::Stop => break,
            }
        }
        self.finish();
    }
}

struct RecordingOut {
    video: Arc<VideoPipe>,
    audio: Vec<Arc<AudioPipe>>,
    sub: u64,
    tx: Sender<RecMsg>,
    thread: Option<JoinHandle<()>>,
    bytes: Arc<AtomicU64>,
    frames: Arc<AtomicU64>,
    stopping: bool,
    /// Waiting for [`Held::begin`].
    held: bool,
    first_ns: Arc<AtomicI64>,
    /// The canvas's dropped and the encoder's skipped frames when it began.
    skipped_base: u32,
}

impl RecordingOut {
    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

// ---------------------------------------------------------------- streams

/// A destination's sender.
enum Out {
    Rtmp(RtmpSender),
    /// Several picture tracks in one RTMP stream (Enhanced Broadcasting).
    Multi(RtmpSender),
    Srt(Mutex<SrtOut>),
    Udp(Mutex<UdpOut>),
    Whip(Mutex<WhipSender>),
    /// An RTMP stream with a backup connection beside it.
    Failover(Failover),
}

struct SrtOut {
    mux: Muxer,
    sender: SrtSender,
}

/// MPEG-TS over plain UDP (`udp://host:port`, multicast too): seven TS packets a datagram, as
/// players and hardware decoders expect. No connection, so it's live from the start.
struct UdpOut {
    mux: Muxer,
    socket: std::net::UdpSocket,
    to: std::net::SocketAddr,
    sent: u64,
    /// Datagrams the system didn't take.
    dropped: u64,
    warned: bool,
}

impl UdpOut {
    fn send(&mut self, packets: &[u8]) {
        for datagram in packets.chunks(188 * 7) {
            match self.socket.send_to(datagram, self.to) {
                Ok(n) => self.sent += n as u64,
                Err(e) => {
                    self.dropped += 1;
                    if !self.warned {
                        self.warned = true;
                        tracing::warn!(%e, to = %self.to, "own outputs: UDP not sent");
                    }
                }
            }
        }
    }
}

/// Where a `udp://host:port[?options]` address sends to (`@` before the host, as some players
/// write a multicast group, is allowed).
fn udp_target(server: &str) -> Result<std::net::SocketAddr, String> {
    use std::net::ToSocketAddrs;
    let rest = server.trim();
    let rest = rest.get(6..).unwrap_or_default();
    let host = rest.split(['?', '/']).next().unwrap_or_default().trim_start_matches('@');
    host.to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .ok_or_else(|| format!("{host} isn't an address to send to (udp://host:port)."))
}

struct Stats {
    connected: bool,
    sent_bytes: u64,
    dropped: u64,
    error: Option<String>,
    retry_in: Option<Duration>,
    /// An SRT listener: the players connected now.
    players: Option<u32>,
}

/// Gives an RTMP sender a picture's decoder configuration: the record as the encoder made it for
/// HEVC and AV1, H.264's parameter sets.
fn rtmp_format(s: &RtmpSender, format: &VideoFormat) {
    if matches!(format.codec, VideoCodec::Hevc { .. } | VideoCodec::Av1) {
        s.config_record(&format.config);
    } else {
        s.parameter_sets(&format.parameter_sets);
    }
}

impl Out {
    fn parameter_sets(&self, track: u8, format: &VideoFormat) {
        let sets = &format.parameter_sets;
        match self {
            Out::Failover(f) => f.both().into_iter().for_each(|s| rtmp_format(s, format)),
            Out::Multi(s) => s.track_config_record(track as usize, &format.config),
            // HEVC and AV1 over Enhanced RTMP take the `hvcC` or `av1C` record as the encoder made it
            Out::Rtmp(s) if matches!(format.codec, VideoCodec::Hevc { .. } | VideoCodec::Av1) => {
                s.config_record(&format.config)
            }
            Out::Rtmp(s) => s.parameter_sets(sets),
            Out::Srt(s) => s.lock().mux.parameter_sets(sets.to_vec()),
            Out::Udp(s) => s.lock().mux.parameter_sets(sets.to_vec()),
            Out::Whip(s) => s.lock().parameter_sets(sets),
        }
    }

    fn video(&self, track: u8, p: &Pkt, pts_us: u64, dts_us: u64) {
        match self {
            Out::Multi(s) => s.track_video(track as usize, &p.data, NalFormat::LengthPrefixed, pts_us, dts_us, p.key),
            Out::Rtmp(s) => s.video(&p.data, NalFormat::LengthPrefixed, pts_us, dts_us, p.key),
            Out::Failover(f) => {
                if f.takes_picture(p.key) {
                    f.active().video(&p.data, NalFormat::LengthPrefixed, pts_us, dts_us, p.key)
                }
            }
            Out::Srt(s) => {
                let mut o = s.lock();
                if o.sender.begin_picture(p.key) {
                    let packets = o.mux.video(&p.data, NalFormat::LengthPrefixed, pts_us, Some(dts_us), p.key);
                    o.sender.write(&packets);
                    o.sender.end_frame();
                }
            }
            Out::Udp(s) => {
                let mut o = s.lock();
                let packets = o.mux.video(&p.data, NalFormat::LengthPrefixed, pts_us, Some(dts_us), p.key);
                o.send(&packets);
            }
            Out::Whip(s) => s.lock().video(&p.data, false, pts_us, p.key),
        }
    }

    /// Sound track `track`'s packet: RTMP carries several (Twitch's VOD track after the live
    /// ones), the others the first only.
    fn audio(&self, track: u8, data: &[u8], pts_us: u64) {
        if track > 0 && !matches!(self, Out::Rtmp(_) | Out::Multi(_) | Out::Failover(_)) {
            return;
        }
        match self {
            Out::Rtmp(s) | Out::Multi(s) => s.track_audio(track as usize, data, pts_us),
            Out::Failover(f) => f.active().track_audio(track as usize, data, pts_us),
            Out::Srt(s) => {
                let mut o = s.lock();
                if !o.sender.waiting_for_keyframe() {
                    let packets = o.mux.audio(data, pts_us);
                    o.sender.write(&packets);
                    o.sender.flush();
                }
            }
            Out::Udp(s) => {
                let mut o = s.lock();
                let packets = o.mux.audio(data, pts_us);
                o.send(&packets);
            }
            Out::Whip(s) => s.lock().audio(data, pts_us),
        }
    }

    fn stats(&self) -> Stats {
        match self {
            Out::Rtmp(s) | Out::Multi(s) => {
                let s = s.stats();
                Stats {
                    connected: s.connected,
                    sent_bytes: s.sent_bytes,
                    dropped: s.dropped,
                    error: s.error,
                    retry_in: s.retry_in,
                    players: None,
                }
            }
            // what is carrying the stream (the bytes the idle connection sent are its own setup)
            Out::Failover(f) => {
                let a = f.active().stats();
                Stats {
                    connected: a.connected,
                    sent_bytes: f.main.stats().sent_bytes + f.backup.stats().sent_bytes,
                    dropped: a.dropped,
                    error: a.error,
                    retry_in: a.retry_in,
                    players: None,
                }
            }
            Out::Srt(s) => {
                let s = s.lock().sender.stats();
                // a listener is up while its port is open, with or without a player
                Stats {
                    connected: s.connected || s.listening,
                    sent_bytes: s.sent_bytes,
                    dropped: if s.listening { 0 } else { s.dropped },
                    error: s.error,
                    retry_in: s.retry_in,
                    players: s.listening.then_some(s.players),
                }
            }
            Out::Udp(s) => {
                let s = s.lock();
                Stats {
                    connected: true,
                    sent_bytes: s.sent,
                    dropped: s.dropped,
                    error: None,
                    retry_in: None,
                    players: None,
                }
            }
            Out::Whip(s) => {
                let s = s.lock().stats();
                Stats {
                    connected: s.connected,
                    sent_bytes: s.sent_bytes,
                    dropped: s.dropped,
                    error: s.error,
                    retry_in: s.retry_in,
                    players: None,
                }
            }
        }
    }

    /// Whether the connection is up (always, for UDP).
    fn connected(&self) -> bool {
        match self {
            Out::Rtmp(s) | Out::Multi(s) => s.stats().connected,
            Out::Failover(f) => f.active().stats().connected,
            Out::Srt(s) => s.lock().sender.stats().connected,
            Out::Udp(_) => true,
            Out::Whip(s) => s.lock().stats().connected,
        }
    }

    /// The wait before the first try again when the connection drops ("Between tries"), growing
    /// a little each try after.
    fn set_retry_wait(&self, wait: Duration) {
        match self {
            Out::Rtmp(s) | Out::Multi(s) => s.set_retry_wait(wait),
            // (the main connection's tries; the backup is tried every few seconds anyway)
            Out::Failover(f) => f.main.set_retry_wait(wait),
            Out::Srt(s) => s.lock().sender.set_retry_wait(wait),
            Out::Udp(_) => {}
            Out::Whip(s) => s.lock().set_retry_wait(wait),
        }
    }

    fn take_keyframe_request(&self) -> bool {
        match self {
            Out::Rtmp(s) | Out::Multi(s) => s.take_keyframe_request(),
            Out::Failover(f) => f.take_keyframe_request(),
            Out::Srt(s) => s.lock().sender.take_keyframe_request(),
            Out::Udp(_) => false,
            Out::Whip(s) => s.lock().take_keyframe_request(),
        }
    }

    /// Bytes waiting for the network, where the sender counts them.
    fn queued_bytes(&self) -> Option<u64> {
        match self {
            Out::Rtmp(s) | Out::Multi(s) => Some(s.queued_bytes()),
            Out::Failover(f) => Some(f.active().queued_bytes()),
            Out::Srt(s) => Some(s.lock().sender.queued() as u64 * lightair_feed::srt::DATAGRAM as u64),
            Out::Udp(_) => None,
            Out::Whip(s) => Some(s.lock().queued_bytes()),
        }
    }

    fn set_bitrate(&self, kbps: u32) {
        if let Out::Rtmp(s) | Out::Multi(s) = self {
            s.set_bitrate(kbps);
        } else if let Out::Failover(f) = self {
            f.both().into_iter().for_each(|s| s.set_bitrate(kbps));
        }
    }

    /// Looks at a destination with a backup: switches when it's time, and says where the stream is.
    fn failover_tick(&self) -> Option<crate::outputs::BackupState> {
        if let Out::Failover(f) = self { Some(f.tick()) } else { None }
    }

    /// The main stream is down but the backup is up and has yet to take over.
    fn failing_over(&self) -> bool {
        matches!(self, Out::Failover(f) if f.holding())
    }
}

/// The destinations streaming with a backup, to switch one back to its main stream.
static FAILOVERS: std::sync::LazyLock<Mutex<std::collections::HashMap<Id, std::sync::Weak<Out>>>> =
    std::sync::LazyLock::new(Default::default);

/// "Back to main": a destination that is on its backup stream goes back to the main one now,
/// if the main one is up. Whether it did.
pub fn back_to_main(id: Id) -> bool {
    let out = FAILOVERS.lock().get(&id).and_then(std::sync::Weak::upgrade);
    matches!(out.as_deref(), Some(Out::Failover(f)) if f.back_to_main())
}

/// What a destination's sender is handed; pictures and formats by picture track (0 when it
/// has one).
enum Item {
    /// The picture's format (its parameter sets and decoder configuration record) from now on.
    Format(u8, Arc<VideoFormat>),
    Video(u8, Arc<Pkt>),
    /// A sound track's packet (0 the first).
    Audio(u8, Arc<Pkt>),
    End,
}

struct StreamSink {
    tx: Sender<(Instant, Item)>,
    delay: Duration,
    /// The picture track it is (0 when the destination has one).
    track: u8,
    /// The format whose parameter sets were sent last.
    format: Mutex<Option<Arc<VideoFormat>>>,
}

impl Sink for StreamSink {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>) {
        let due = Instant::now() + self.delay;
        {
            let mut f = self.format.lock();
            if f.as_ref().is_none_or(|x| !Arc::ptr_eq(x, format)) {
                *f = Some(format.clone());
                let _ = self.tx.send((due, Item::Format(self.track, format.clone())));
            }
        }
        let _ = self.tx.send((due, Item::Video(self.track, packet.clone())));
    }
    fn audio(&self, track: usize, packet: &Arc<Pkt>) {
        if let Ok(track) = u8::try_from(track) {
            let _ = self.tx.send((Instant::now() + self.delay, Item::Audio(track, packet.clone())));
        }
    }
}

/// A delayed stream's "preserve cutoff point": what its pump needs to hold its packets while the
/// connection is down.
struct Preserve {
    key: OutputKey,
    delay: Duration,
}

/// Hands a destination's packets to its sender, each when its delay is up.
///
/// With `preserve` (a delay that preserves its cutoff point): once the connection has been up,
/// nothing is handed over while it's down; when it's back, the pictures from the last keyframe
/// before the cut go again, and everything after follows as late as the connection was down
/// (the delay grows by the outage), so viewers miss nothing.
fn pump(
    rx: Receiver<(Instant, Item)>,
    out: Arc<Out>,
    base_ns: i64,
    abort: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    preserve: Option<Preserve>,
) {
    let us = |ns: i64| ((ns - base_ns).max(0) / 1000) as u64;
    let send = |item: &Item, count: bool| match item {
        Item::Format(track, format) => out.parameter_sets(*track, format),
        Item::Video(track, p) => {
            out.video(*track, p, us(p.pts), us(p.dts));
            if count {
                frames.fetch_add(1, Ordering::Relaxed);
            }
        }
        Item::Audio(track, p) => out.audio(*track, &p.data, us(p.pts)),
        Item::End => {}
    };
    // preserving the cutoff: how much later than planned everything goes now, whether the
    // connection was ever up, and what was sent since the last keyframe (the format first)
    let mut shift = Duration::ZERO;
    let mut ever = false;
    let mut format: Option<Item> = None;
    let mut since_key: Vec<Item> = Vec::new();
    'items: while let Ok((due, item)) = rx.recv() {
        loop {
            if abort.load(Ordering::Acquire) {
                break 'items;
            }
            if let Some(p) = &preserve {
                if out.connected() {
                    ever = true;
                } else if ever {
                    // the connection dropped: hold everything until it's back
                    let cut = Instant::now();
                    while !out.connected() {
                        if abort.load(Ordering::Acquire) {
                            break 'items;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    shift += cut.elapsed();
                    let delay_s = (p.delay + shift).as_secs().min(u32::MAX as u64) as u32;
                    runtime().update(p.key, |st| st.delay_s = delay_s);
                    tracing::info!(id = ?p.key, delay_s, "own outputs: back where the stream was cut");
                    // from the last keyframe before the cut again
                    if let Some(f) = &format {
                        send(f, false);
                    }
                    for i in &since_key {
                        send(i, false);
                    }
                    continue;
                }
            }
            let now = Instant::now();
            if due + shift <= now {
                break;
            }
            std::thread::sleep((due + shift - now).min(Duration::from_millis(50)));
        }
        if matches!(item, Item::End) {
            break;
        }
        send(&item, true);
        if preserve.is_some() {
            match &item {
                Item::Format(..) => format = Some(item),
                Item::Video(0, p) if p.key => since_key = vec![item],
                // nothing to start from before the first keyframe
                _ if since_key.is_empty() => {}
                _ => since_key.push(item),
            }
        }
    }
}

/// The bitrate a destination can carry now, when it follows its connection: down a fifth when
/// more than a second waits, up a tenth after ten calm seconds; between a quarter of the set
/// bitrate and the set bitrate. With several picture tracks it's their total, shared out by
/// `levels`.
struct Adapt {
    max: u32,
    target: u32,
    calm_since: Option<Instant>,
    last_step: Instant,
    /// Each picture track's bitrate at each level, lowest first (one track: none and the set
    /// bitrate).
    levels: Vec<Vec<u32>>,
}

impl Adapt {
    fn new(max: u32, levels: Vec<Vec<u32>>) -> Adapt {
        Adapt { max, target: max, calm_since: None, last_step: Instant::now(), levels }
    }

    /// Each picture track's bitrate for `total` kbps together: between the two levels around it,
    /// each track the same part of the way from one to the next; below the lowest level, that
    /// level scaled down.
    fn split(&self, total: u32) -> Vec<u32> {
        let sum = |l: &Vec<u32>| l.iter().map(|&b| b as u64).sum::<u64>();
        let Some(lowest) = self.levels.first() else { return vec![total] };
        let rates: Vec<u64> = match self.levels.iter().rposition(|l| sum(l) <= total as u64) {
            None => {
                let all = sum(lowest).max(1);
                lowest.iter().map(|&b| b as u64 * total as u64 / all).collect()
            }
            Some(at) => {
                let (base, upper) = (&self.levels[at], &self.levels[(at + 1).min(self.levels.len() - 1)]);
                let deltas: Vec<i64> = base.iter().zip(upper).map(|(&b, &u)| u as i64 - b as i64).collect();
                let room = (total as u64 - sum(base)) as f64;
                let part = (room / deltas.iter().sum::<i64>().max(1) as f64).min(1.0);
                base.iter()
                    .zip(&deltas)
                    .map(|(&b, &d)| (b as i64 + (d as f64 * part).round() as i64).max(0) as u64)
                    .collect()
            }
        };
        rates.into_iter().map(|r| r.clamp(50, u32::MAX as u64) as u32).collect()
    }

    fn step(&mut self, queued_bytes: u64, audio_kbps: u32) -> u32 {
        let now = Instant::now();
        let total = (self.target + audio_kbps).max(1) as u64;
        let waiting_ms = queued_bytes * 8 / total;
        let floor = (self.max / 4).max(300).min(self.max);
        if waiting_ms > 1000 && now.duration_since(self.last_step) >= Duration::from_secs(1) {
            self.target = (self.target * 4 / 5).max(floor);
            self.calm_since = None;
            self.last_step = now;
        } else if waiting_ms < 100 {
            let since = *self.calm_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_secs(10) && self.target < self.max {
                self.target = (self.target + self.max / 10).min(self.max);
                self.calm_since = Some(now);
                self.last_step = now;
            }
        } else {
            self.calm_since = None;
        }
        self.target
    }
}

/// Watches a destination: its state for the interface, keyframes it asks for, reconnects and
/// their limit, the adaptive bitrate.
struct Watch {
    key: OutputKey,
    out: Arc<Out>,
    /// Its video encoders: one, or a multitrack stream's tracks (the first the main one).
    videos: Vec<Weak<VideoPipe>>,
    /// Its sound tracks' encoders, in track order.
    audio: Vec<Weak<AudioPipe>>,
    sub: u64,
    retries: u32,
    adapt: Option<Adapt>,
    /// Every sound track's bitrate together.
    audio_kbps: u32,
    /// Its picture's set bitrate (kbps), changed while live by [`set_stream_bitrates`].
    kbps: Arc<AtomicU32>,
    frames: Arc<AtomicU64>,
    stopping: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    pump: JoinHandle<()>,
}

impl Watch {
    /// Its set bitrate changed while live (the encoder already runs at it): adaptive bitrate
    /// works up to the new one, from it when it's higher, and the sender is told.
    fn rate_changed(&mut self, kbps: u32) {
        let video = match self.adapt.as_mut() {
            Some(a) => {
                let (raised, before) = (kbps > a.max, a.target);
                *a = Adapt::new(kbps, vec![vec![0], vec![kbps]]);
                if !raised {
                    a.target = before.min(kbps);
                }
                for v in self.videos.iter().filter_map(Weak::upgrade) {
                    v.want(self.sub, a.target);
                }
                runtime().update(self.key, |st| st.target_kbps = kbps);
                a.target
            }
            None => kbps,
        };
        self.out.set_bitrate(video + self.audio_kbps);
        tracing::info!(id = ?self.key, kbps, "own outputs: stream bitrate changed");
    }

    fn give_up(&self, why: String) {
        tracing::warn!(%why, "own outputs: stream stopped");
        self.abort.store(true, Ordering::Release);
        for v in self.videos.iter().filter_map(Weak::upgrade) {
            v.unsubscribe(self.sub);
        }
        for a in self.audio.iter().filter_map(Weak::upgrade) {
            a.unsubscribe(self.sub);
        }
        runtime().update(self.key, |s| {
            s.state = OutputState::Failed(why);
            s.reconnect = None;
        });
    }

    fn run(mut self) {
        let mut ever = false;
        let mut adapt_at = Instant::now();
        let mut kbps = self.kbps.load(Ordering::Acquire);
        let (mut sent_bytes, mut sent_at, mut send_kbps) = (0u64, Instant::now(), 0u32);
        loop {
            if self.pump.is_finished() {
                break;
            }
            let asked = self.kbps.load(Ordering::Acquire);
            if asked != kbps {
                kbps = asked;
                self.rate_changed(kbps);
            }
            if self.out.take_keyframe_request()
                && let Some(v) = self.videos.first().and_then(Weak::upgrade)
            {
                v.ask_keyframe();
            }
            let s = self.out.stats();
            let backup = self.out.failover_tick();
            let failing_over = self.out.failing_over();
            if sent_at.elapsed() >= Duration::from_secs(2) {
                send_kbps =
                    (s.sent_bytes.saturating_sub(sent_bytes) * 8 / 1000 / sent_at.elapsed().as_secs().max(1)) as u32;
                (sent_bytes, sent_at) = (s.sent_bytes, Instant::now());
            }
            let frames = self.frames.load(Ordering::Relaxed);
            let stopping = self.stopping.load(Ordering::Acquire);
            let mut give_up = None;
            runtime().update(self.key, |st| {
                st.bytes = s.sent_bytes;
                st.players = s.players;
                st.send_kbps = send_kbps;
                if let Some(b) = backup {
                    st.backup = b;
                }
                st.dropped_frames = s.dropped.min(i32::MAX as u64) as i32;
                st.total_frames = frames.min(i32::MAX as u64) as i32;
                if stopping || matches!(st.state, OutputState::Failed(_)) {
                    return;
                }
                if s.connected {
                    let since = match st.state {
                        OutputState::Reconnecting { since } | OutputState::Active { since } => since,
                        _ => Instant::now(),
                    };
                    st.state = OutputState::Active { since };
                    st.reconnect = None;
                    ever = true;
                } else if ever {
                    let since = match st.state {
                        OutputState::Active { since } | OutputState::Reconnecting { since } => since,
                        _ => Instant::now(),
                    };
                    st.state = OutputState::Reconnecting { since };
                    let next_at = Instant::now() + s.retry_in.unwrap_or_default();
                    let info = match st.reconnect {
                        None => ReconnectInfo { attempt: 1, retries: self.retries, next_at },
                        // a new wait: the try before it failed
                        Some(r) if next_at > r.next_at + Duration::from_millis(500) => {
                            ReconnectInfo { attempt: r.attempt + 1, retries: self.retries, next_at }
                        }
                        Some(r) => r,
                    };
                    if info.attempt > self.retries && !failing_over {
                        give_up = Some("The connection to the server was lost.".to_string());
                    }
                    st.reconnect = Some(info);
                } else if let Some(e) = &s.error {
                    give_up = Some(format!(
                        "Couldn't connect to the server. Check the server address and your connection. ({e})"
                    ));
                }
            });
            if let Some(why) = give_up {
                self.give_up(why);
                break;
            }
            if let Some(a) = self.adapt.as_mut()
                && adapt_at.elapsed() >= Duration::from_secs(1)
                && let Some(queued) = self.out.queued_bytes()
            {
                adapt_at = Instant::now();
                let before = a.target;
                let target = a.step(queued, self.audio_kbps);
                if target != before {
                    for (v, kbps) in self.videos.iter().zip(a.split(target)) {
                        if let Some(v) = v.upgrade() {
                            v.want(self.sub, kbps);
                        }
                    }
                    self.out.set_bitrate(target + self.audio_kbps);
                }
                let max = a.max;
                // what it sends: its encoder's bitrate, lower than its own when it shares the
                // encoder with a slower connection
                let sent = match self.videos.as_slice() {
                    [v] => v.upgrade().map_or(target, |v| v.now_kbps.load(Ordering::Acquire)),
                    _ => target,
                };
                runtime().update(self.key, |st| {
                    st.current_kbps = sent;
                    st.target_kbps = max;
                });
            }
            std::thread::sleep(WATCH);
        }
        let _ = self.pump.join();
        runtime().update(self.key, |st| {
            if !matches!(st.state, OutputState::Failed(_)) {
                st.state = OutputState::Idle;
            }
            st.reconnect = None;
        });
    }
}

struct StreamOut {
    video: Arc<VideoPipe>,
    /// A multitrack stream's other tracks, in order.
    extra: Vec<Arc<VideoPipe>>,
    /// Its sound tracks' encoders, in track order (the first the main one).
    audio: Vec<Arc<AudioPipe>>,
    sub: u64,
    tx: Sender<(Instant, Item)>,
    delay: Duration,
    stopping: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    watch: Option<JoinHandle<()>>,
    skipped_base: u32,
    /// Its picture's set bitrate, shared with its watch (`None`: a multitrack stream, whose
    /// tracks' rates come from the platform's plan).
    kbps: Option<Arc<AtomicU32>>,
}

impl StreamOut {
    /// Its video encoders, the main one first.
    fn videos(&self) -> Vec<Arc<VideoPipe>> {
        std::iter::once(&self.video).chain(&self.extra).cloned().collect()
    }

    fn finished(&self) -> bool {
        self.watch.as_ref().is_none_or(|t| t.is_finished())
    }
}

/// Sends from the local address `ip` (`StreamNet::bind_ip`); a socket of the other family is
/// left to the system.
#[cfg(unix)]
fn bind_to(ip: std::net::IpAddr) -> Bind {
    Bind::new(move |fd, v6| {
        let r = match ip {
            std::net::IpAddr::V4(a) if !v6 => {
                let sa = libc::sockaddr_in {
                    sin_len: std::mem::size_of::<libc::sockaddr_in>() as u8,
                    sin_family: libc::AF_INET as u8,
                    sin_port: 0,
                    sin_addr: libc::in_addr { s_addr: u32::from_ne_bytes(a.octets()) },
                    sin_zero: [0; 8],
                };
                unsafe {
                    libc::bind(
                        fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                    )
                }
            }
            std::net::IpAddr::V6(a) if v6 => {
                let sa = libc::sockaddr_in6 {
                    sin6_len: std::mem::size_of::<libc::sockaddr_in6>() as u8,
                    sin6_family: libc::AF_INET6 as u8,
                    sin6_port: 0,
                    sin6_flowinfo: 0,
                    sin6_addr: libc::in6_addr { s6_addr: a.octets() },
                    sin6_scope_id: 0,
                };
                unsafe {
                    libc::bind(
                        fd,
                        &sa as *const _ as *const libc::sockaddr,
                        std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                    )
                }
            }
            _ => 0,
        };
        if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    })
}

/// Sends from the local address `ip` (`StreamNet::bind_ip`); a socket of the other family is
/// left to the system.
#[cfg(windows)]
fn bind_to(ip: std::net::IpAddr) -> Bind {
    /// WinSock's `SOCKADDR_IN` and `SOCKADDR_IN6`, port and address in network order.
    #[repr(C)]
    struct V4 {
        family: u16,
        port: u16,
        addr: [u8; 4],
        zero: [u8; 8],
    }
    #[repr(C)]
    struct V6 {
        family: u16,
        port: u16,
        flowinfo: u32,
        addr: [u8; 16],
        scope_id: u32,
    }
    const AF_INET: u16 = 2;
    const AF_INET6: u16 = 23;
    #[link(name = "ws2_32")]
    unsafe extern "system" {
        fn bind(socket: usize, name: *const std::ffi::c_void, length: i32) -> i32;
    }
    Bind::new(move |socket, v6| {
        let socket = socket as usize;
        let r = match ip {
            std::net::IpAddr::V4(a) if !v6 => {
                let sa = V4 { family: AF_INET, port: 0, addr: a.octets(), zero: [0; 8] };
                // SAFETY: `sa` is a whole SOCKADDR_IN, alive for the call.
                unsafe { bind(socket, &sa as *const V4 as *const _, std::mem::size_of::<V4>() as i32) }
            }
            std::net::IpAddr::V6(a) if v6 => {
                let sa = V6 { family: AF_INET6, port: 0, flowinfo: 0, addr: a.octets(), scope_id: 0 };
                // SAFETY: `sa` is a whole SOCKADDR_IN6, alive for the call.
                unsafe { bind(socket, &sa as *const V6 as *const _, std::mem::size_of::<V6>() as i32) }
            }
            _ => 0,
        };
        if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    })
}

// ---------------------------------------------------------------- replay buffers

struct Ring {
    video: VecDeque<Arc<Pkt>>,
    audio: VecDeque<Arc<Pkt>>,
    format: Option<Arc<VideoFormat>>,
}

struct ClipSink {
    ring: Mutex<Ring>,
    keep_ns: i64,
}

impl Sink for ClipSink {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>) {
        let mut r = self.ring.lock();
        if r.format.as_ref().is_none_or(|f| !Arc::ptr_eq(f, format)) {
            // another format (the encoder was opened again): what came before can't join it
            if r.format.as_ref().is_some_and(|f| **f != **format) {
                r.video.clear();
            }
            r.format = Some(format.clone());
        }
        if r.video.is_empty() && !packet.key {
            return;
        }
        r.video.push_back(packet.clone());
        // whole groups of pictures, from the newest keyframe at least `keep` old
        let cutoff = packet.pts - self.keep_ns;
        while let Some(i) = r.video.iter().skip(1).position(|p| p.key).map(|i| i + 1) {
            if r.video[i].pts > cutoff {
                break;
            }
            r.video.drain(..i);
        }
        let first = r.video.front().map_or(packet.pts, |p| p.pts);
        while r.audio.front().is_some_and(|a| a.pts < first - 1_000_000_000) {
            r.audio.pop_front();
        }
    }
    fn audio(&self, track: usize, packet: &Arc<Pkt>) {
        if track != 0 {
            return;
        }
        let mut r = self.ring.lock();
        r.audio.push_back(packet.clone());
        // without pictures for a while, sound is kept as long
        while r.audio.front().is_some_and(|a| packet.pts - a.pts > self.keep_ns + 2_000_000_000) {
            r.audio.pop_front();
        }
    }
}

struct ClipsOut {
    video: Arc<VideoPipe>,
    audio: Arc<AudioPipe>,
    sub: u64,
    sink: Arc<ClipSink>,
    folder: PathBuf,
    label: Option<String>,
    audio_format: AudioFormat,
}

/// Writes a replay buffer's packets as a clip (own thread), and reports it saved.
fn write_clip(
    canvas: Id,
    path: PathBuf,
    video: Vec<Arc<Pkt>>,
    audio: Vec<Arc<Pkt>>,
    vf: Arc<VideoFormat>,
    af: AudioFormat,
) {
    let container = if vf.codec.is_nal() { FileContainer::Mp4 } else { FileContainer::Mov };
    let tracks = vec![
        TrackSpec::new(TrackFormat::Video((*vf).clone())),
        TrackSpec::new(TrackFormat::Audio(af)).named(track_name(0)),
    ];
    let options = RecorderOptions { sync_fragments: false, ..RecorderOptions::default() };
    let layout = if vf.codec.is_nal() { NalLayout::LengthPrefixed } else { NalLayout::Raw };
    let result = (|| -> Result<lightair_encode::Finished, lightair_encode::Error> {
        let mut rec = Recorder::create(&path, container, tracks, options)?;
        // in decode order across the two tracks
        let (mut v, mut a) = (video.iter().peekable(), audio.iter().peekable());
        loop {
            let take_video = match (v.peek(), a.peek()) {
                (Some(x), Some(y)) => x.dts <= y.pts,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_video {
                let p = v.next().unwrap();
                rec.write(0, Packet { data: &p.data, layout, pts_ns: p.pts, dts_ns: p.dts, keyframe: p.key })?;
            } else {
                let p = a.next().unwrap();
                rec.write(1, Packet::audio(&p.data, p.pts))?;
            }
        }
        rec.finish()
    })();
    match result {
        Ok(done) => {
            tracing::info!(path = %done.path.display(), "own outputs: clip saved");
            *crate::outputs::LAST_CLIP.lock() = Some((canvas, std::time::Instant::now()));
            runtime().update(OutputKey::Clips(canvas), |s| {
                s.path = Some(done.path);
                s.saved_clips += 1;
            });
        }
        Err(e) => {
            tracing::error!(%e, "own outputs: the clip couldn't be written");
            let _ = std::fs::remove_file(&path);
        }
    }
}

// ---------------------------------------------------------------- the outputs

#[derive(Default)]
struct State {
    videos: Vec<Arc<VideoPipe>>,
    audios: Vec<Arc<AudioPipe>>,
    recordings: HashMap<Id, RecordingOut>,
    streams: HashMap<Id, StreamOut>,
    clips: HashMap<Id, ClipsOut>,
    /// The virtual camera's tap.
    camera: Option<u64>,
    /// The scene the compositor draws for the virtual camera alone (its "one scene" mode), by
    /// the key its frames are handed over under.
    camera_scene: Option<Id>,
    /// Follows what the apps reading the virtual camera want (macOS).
    camera_follow: Option<camera::Follow>,
    rtsp: Option<RtspOut>,
    /// The program for guests, by version (`lightair-guests`' `ReturnQuality` index).
    guests: [Option<GuestsOut>; 2],
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().get_or_insert_with(State::default))
}

impl State {
    /// A video encoder for `canvas` with these settings: a running one when they match (and
    /// `exclusive` is false), else a new one.
    fn video_pipe(
        &mut self,
        canvas: Id,
        enc: &EncoderConfig,
        reorder: bool,
        exclusive: bool,
        carry: Carry,
    ) -> Result<Arc<VideoPipe>, String> {
        self.video_pipe_in(canvas, enc, reorder, exclusive, carry, None)
    }

    /// [`State::video_pipe`], a track of a multitrack stream when `track` is given (its own,
    /// its keyframes on the stream's beat, with the plan's profile and ceiling).
    fn video_pipe_in(
        &mut self,
        canvas: Id,
        enc: &EncoderConfig,
        reorder: bool,
        exclusive: bool,
        carry: Carry,
        track: Option<TrackSetup>,
    ) -> Result<Arc<VideoPipe>, String> {
        let exclusive = exclusive || track.is_some();
        let (cw, ch, num, den) = canvas_shape(canvas).ok_or_else(|| "The canvas isn't ready yet.".to_string())?;
        let (w, h) = enc.scaled.unwrap_or((cw, ch));
        let adv = enc.advanced;
        // an HDR canvas's recording on HEVC: Main 10 (8 bits can't carry HDR)
        let hdr_file = matches!(carry, Carry::File { .. })
            && crate::show::snapshot()
                .is_some_and(|s| s.workspace.canvas_colour(canvas).is_hdr() && !s.workspace.outputs.recording.sdr_copy);
        let codec = match (video_codec(&enc.video_encoder), &track) {
            (VideoCodec::Hevc { .. }, Some(t)) => VideoCodec::Hevc { main10: t.tune.main10 },
            (VideoCodec::Hevc { .. }, None) => VideoCodec::Hevc {
                main10: hdr_file
                    || adv.profile == Some(VideoProfile::Main10)
                    || (enc.ten_bit && adv.profile != Some(VideoProfile::Main)),
            },
            (VideoCodec::ProRes(_), _) => VideoCodec::ProRes(prores_of(enc.prores)),
            (codec, _) => codec,
        };
        // transparency kept: HEVC with alpha, 8 bits (VideoToolbox; macOS only)
        let alpha = enc.alpha && cfg!(target_os = "macos") && track.is_none();
        let codec = if alpha { VideoCodec::Hevc { main10: false } } else { codec };
        // the Advanced settings (a multitrack stream's track follows the plan instead)
        let own = track.is_none();
        let rate = adv.rate_control.filter(|_| own);
        let cbr = match rate {
            Some(RateControl::Cbr) => true,
            Some(_) => false,
            None => enc.constant_bitrate,
        };
        let av1_ten_bit = codec == VideoCodec::Av1 && enc.ten_bit && track.is_none();
        let prores = matches!(codec, VideoCodec::ProRes(_));
        let key = VideoKey {
            codec,
            width: w.max(2) & !1,
            height: h.max(2) & !1,
            divisor: enc.fps_divisor.max(1),
            kbps: if prores { 0 } else { enc.video_bitrate_kbps.max(100) },
            cbr,
            keyint_ms: enc.keyint_ms.filter(|_| own).unwrap_or(enc.keyint_sec.max(1) * 1000).clamp(100, 60_000),
            reorder: reorder && !prores && !(own && adv.bframes == Some(0)),
            bframes: adv.bframes.filter(|b| own && *b > 0).map(u32::from),
            profile: match (&track, adv.profile) {
                (Some(t), _) => t.tune.profile,
                (None, Some(VideoProfile::Baseline)) => H264Profile::Baseline,
                (None, Some(VideoProfile::Main)) => H264Profile::Main,
                (None, _) => H264Profile::High,
            },
            level: adv.level.filter(|_| own),
            peak: match (&track, rate) {
                (Some(t), _) => t.tune.peak_kbps,
                (None, Some(RateControl::Vbr { max_kbps })) => max_kbps,
                (None, _) => None,
            }
            .filter(|_| !cbr),
            quality: match (&track, rate) {
                (Some(t), _) => t.tune.quality,
                (None, Some(r)) => r.quality().map(|q| (q * 100.0).round() as u8),
                (None, None) => None,
            }
            .filter(|_| !prores),
            spatial_aq: track.as_ref().and_then(|t| t.tune.spatial_aq),
            fast_scale: track.as_ref().is_some_and(|t| t.tune.fast_scale),
            av1_ten_bit,
            alpha,
            maker: pictures::maker_of(&enc.video_encoder),
            adapts: enc.adaptive,
            owner: if exclusive { next_id() } else { 0 },
            software: outputs::is_software(&enc.video_encoder),
            // (an alpha layer is encoded from the compositor's BGRA as it is: BT.709, limited)
            color: if alpha { Color::SRGB } else { colour_of(canvas, carry, codec) },
        };
        let rank = match carry {
            Carry::Stream => Rank::Live,
            _ if crate::studio_take::is_part(canvas) => Rank::Part,
            _ => Rank::Video,
        };
        if let Some(p) = self.videos.iter().find(|p| p.matches(&key) && *p.canvas.lock() == canvas) {
            p.seat.raise(rank);
            return Ok(p.clone());
        }
        // keyframes come on the program clock (`VideoPipe::push`): the encoder's own never first
        let keyframe_interval_s = key.keyint_ms as f32 / 1000.0 * 2.0 + 1.0;
        let settings = VideoSettings {
            codec,
            width: key.width,
            height: key.height,
            fps_num: num,
            fps_den: den.saturating_mul(key.divisor),
            bitrate_kbps: key.kbps,
            // constant bitrate: the encoder's own mode, held at the bitrate (a ceiling equal to the
            // average kept VideoToolbox at about 70 % of it)
            max_bitrate_kbps: if key.cbr { None } else { key.peak.map(|p| p.max(key.kbps)) },
            constant_bitrate: key.cbr,
            keyframe_interval_s,
            // (a raw take's own files aren't watched as they're made)
            realtime: !(cfg!(target_os = "macos") && crate::studio_take::feeds(canvas)),
            allow_reordering: key.reorder,
            input: input_for(codec, &key.color),
            // the canvas's colour as this output carries it
            color: key.color,
            hardware: Hardware::Prefer,
            h264_profile: key.profile,
            bframes: key.bframes,
            h264_level: key.level,
            av1_ten_bit: key.av1_ten_bit,
            quality: key.quality.map(|q| f32::from(q) / 100.0),
            spatial_aq: key.spatial_aq,
            alpha: key.alpha.then_some(lightair_encode::AlphaMode::Premultiplied),
            alpha_quality: None,
            // HDR10's metadata: mastered for the canvas's peak
            hdr: (key.color.transfer == 16).then(|| {
                let peak = crate::show::snapshot().map_or(1000.0, |s| s.workspace.canvas_colour(canvas).nits().1);
                lightair_encode::HdrMetadata::mastered_for(peak.round() as u32)
            }),
        };
        let pipe = VideoPipe::open(key, canvas, settings, track.map(|t| (t.gop, t.place)), rank)?;
        self.videos.push(pipe.clone());
        add_to_feed(canvas, pipe.clone(), (num, den));
        Ok(pipe)
    }

    fn audio_pipe(&mut self, mix: usize, codec: AudioCodec, kbps: u32) -> Result<Arc<AudioPipe>, String> {
        let key = AudioKey { mix: mix.min(5), codec, kbps: audio_kbps(codec, kbps) };
        if let Some(p) = self.audios.iter().find(|p| p.key == key) {
            return Ok(p.clone());
        }
        let pipe = AudioPipe::open(key)?;
        self.audios.push(pipe.clone());
        Ok(pipe)
    }

    /// Takes output `sub` off `pipe`; the encoder goes with its last output, its last pictures
    /// sent first.
    fn release_video(&mut self, pipe: &Arc<VideoPipe>, sub: u64) {
        if pipe.others(sub) == 0 {
            self.videos.retain(|p| !Arc::ptr_eq(p, pipe));
            remove_from_feed(&(pipe.clone() as Arc<dyn Consumer>));
            pipe.encoder.flush();
        }
        pipe.unsubscribe(sub);
    }

    fn release_audio(&mut self, pipe: &Arc<AudioPipe>, sub: u64) {
        if pipe.others(sub) == 0 {
            self.audios.retain(|p| !Arc::ptr_eq(p, pipe));
            pipe.close();
        }
        pipe.unsubscribe(sub);
    }

    /// Encoders no output uses any more (a destination that gave up) go; outputs that have
    /// finished are let go.
    fn cleanup(&mut self) {
        let finished: Vec<Id> =
            self.recordings.iter().filter(|(_, r)| r.stopping && r.finished()).map(|(id, _)| *id).collect();
        for id in finished {
            if let Some(mut r) = self.recordings.remove(&id)
                && let Some(t) = r.thread.take()
            {
                let _ = t.join();
            }
        }
        let finished: Vec<Id> = self.streams.iter().filter(|(_, s)| s.finished()).map(|(id, _)| *id).collect();
        for id in finished {
            if let Some(mut s) = self.streams.remove(&id) {
                for v in s.videos() {
                    self.release_video(&v, s.sub);
                }
                for a in &s.audio {
                    self.release_audio(a, s.sub);
                }
                if let Some(t) = s.watch.take() {
                    let _ = t.join();
                }
            }
        }
        let unused: Vec<Arc<VideoPipe>> = self.videos.iter().filter(|p| p.subs.lock().is_empty()).cloned().collect();
        for p in unused {
            self.release_video(&p, 0);
        }
        let unused: Vec<Arc<AudioPipe>> = self.audios.iter().filter(|p| p.subs.lock().is_empty()).cloned().collect();
        for p in unused {
            self.release_audio(&p, 0);
        }
    }

    fn stop_recording(&mut self, canvas: Id) {
        let Some(r) = self.recordings.get_mut(&canvas) else { return };
        if r.stopping {
            return;
        }
        r.stopping = true;
        runtime().update(OutputKey::Recording(canvas), |s| {
            if s.state.is_running() {
                s.state = OutputState::Stopping
            }
        });
        let (video, audio, sub, tx) = (r.video.clone(), r.audio.clone(), r.sub, r.tx.clone());
        self.release_video(&video, sub);
        for a in &audio {
            self.release_audio(a, sub);
        }
        let _ = tx.send(RecMsg::Stop);
    }

    fn stop_stream(&mut self, id: Id, force: bool) {
        let Some(s) = self.streams.get_mut(&id) else { return };
        if force {
            s.abort.store(true, Ordering::Release);
        }
        if s.stopping.swap(true, Ordering::AcqRel) {
            return;
        }
        let delay = s.delay;
        runtime().update(OutputKey::Stream(id), |st| {
            if st.state.is_running() && st.state != OutputState::Stopping {
                st.state = OutputState::Stopping;
                st.stopping_since = Some(Instant::now());
            }
        });
        let (videos, audio, sub, tx) = (s.videos(), s.audio.clone(), s.sub, s.tx.clone());
        for v in &videos {
            self.release_video(v, sub);
        }
        for a in &audio {
            self.release_audio(a, sub);
        }
        // what's held back still goes out (unless forced), then the connection closes
        let _ = tx.send((Instant::now() + delay, Item::End));
    }

    fn stop_clips(&mut self, canvas: Id) {
        let Some(c) = self.clips.remove(&canvas) else { return };
        self.release_video(&c.video, c.sub);
        self.release_audio(&c.audio, c.sub);
        runtime().update(OutputKey::Clips(canvas), |s| s.state = OutputState::Idle);
    }
}

// ---------------------------------------------------------------- what `Outputs` calls

/// Starts recording `canvas` (`cfg.canvas` keys it) from its compositor's frames.
pub fn start_recording(cfg: &RecordingConfig, canvas: Id) -> Result<(), String> {
    let key = OutputKey::Recording(cfg.canvas);
    with(|st| {
        if let Some(r) = st.recordings.get(&cfg.canvas) {
            if !r.stopping {
                return Ok(());
            }
            // the last one is still finishing its file: wait for it
            if let Some(mut r) = st.recordings.remove(&cfg.canvas)
                && let Some(t) = r.thread.take()
            {
                let _ = t.join();
            }
        }
        if let Some(dir) = cfg.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Can't create the recording folder: {e}"))?;
        }
        let fail = |why: String| {
            runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
            Err(why)
        };
        let container = file_container(cfg.container);
        let enc = &cfg.encoders;
        let codec = video_codec(&enc.video_encoder);
        if container == FileContainer::Mp4 && matches!(codec, VideoCodec::ProRes(_)) {
            return fail("ProRes is recorded in MOV or MKV, not MP4.".into());
        }
        let video = match st.video_pipe(canvas, enc, enc.bframes, false, Carry::File { range: recording_range() }) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        // sound: the encoder's mix, then the extra mixes (up to six tracks); Opus can't go in MOV
        let mut acodec = audio_codec(&enc.audio_encoder);
        if container == FileContainer::Mov {
            acodec = AudioCodec::Aac;
        }
        let mixes: Vec<usize> = match cfg.sound {
            true => std::iter::once(enc.audio_mix).chain(cfg.extra_mixes.iter().copied().take(5)).collect(),
            false => Vec::new(),
        };
        let mut audio = Vec::new();
        for &mix in &mixes {
            match st.audio_pipe(mix, acodec, enc.audio_bitrate_kbps) {
                Ok(a) => audio.push(a),
                Err(e) => {
                    tracing::error!(%e, mix, "own outputs: a sound track left out");
                }
            }
        }
        let (tx, rx) = unbounded();
        let sink: Arc<dyn Sink> = Arc::new(RecordingSink { tx: tx.clone() });
        let bytes = Arc::new(AtomicU64::new(0));
        let frames = Arc::new(AtomicU64::new(0));
        let first_ns = Arc::new(AtomicI64::new(i64::MIN));
        let held = HOLDING.load(Ordering::Acquire);
        let folder = cfg.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let writer = Writer {
            key,
            container,
            folder,
            label: cfg.label.clone(),
            path: cfg.path.clone(),
            audio: audio.iter().map(|a| (a.format_now(), track_name(a.key.mix))).collect(),
            split_ns: cfg.split_minutes.filter(|m| *m > 0).map(|m| m as i64 * 60_000_000_000),
            split_bytes: cfg.split_gb.filter(|g| *g > 0.0).map(|g| (g as f64 * 1e9) as u64),
            file_bytes: 0,
            video: Arc::downgrade(&video),
            bytes: bytes.clone(),
            frames: frames.clone(),
            recorder: None,
            held: VecDeque::new(),
            markers: Vec::new(),
            split: false,
            from: i64::MIN,
            pauses: Vec::new(),
            key_from: i64::MIN,
            want_key: false,
            end_at: i64::MAX,
            first_ns: first_ns.clone(),
            part: crate::studio_take::is_part(cfg.canvas),
            waiting: held,
            last_dts: Vec::new(),
            failed: false,
        };
        runtime().update(key, |s| {
            *s = OutputStatus {
                state: OutputState::Starting,
                path: Some(cfg.path.clone()),
                files: 1,
                ..Default::default()
            }
        });
        let thread = std::thread::Builder::new()
            .name("lightair-record".into())
            .spawn(move || writer.run(rx))
            .map_err(|e| format!("Couldn't start the recording: {e}"));
        let thread = match thread {
            Ok(t) => t,
            Err(e) => {
                st.release_video(&video, 0);
                for a in &audio {
                    st.release_audio(a, 0);
                }
                return fail(e);
            }
        };
        let sub = video.subscribe(sink.clone());
        for (track, a) in audio.iter().enumerate() {
            a.subscribe(track, sink.clone(), sub);
        }
        let skipped_base = dropped_of(canvas) + video.skipped.load(Ordering::Relaxed);
        st.recordings.insert(
            cfg.canvas,
            RecordingOut {
                video,
                audio,
                sub,
                tx,
                thread: Some(thread),
                bytes,
                frames,
                stopping: false,
                held,
                first_ns,
                skipped_base,
            },
        );
        tracing::info!(path = %cfg.path.display(), "own outputs: recording");
        Ok(())
    })
}

/// Whether recordings that start now wait for [`Held::begin`].
static HOLDING: AtomicBool = AtomicBool::new(false);

/// Recordings that begin together, whatever order they're started in: from [`hold`] to
/// [`Held::begin`], each one started waits with its encoder running. Dropped without beginning, they
/// begin then.
#[must_use]
pub struct Held(());

/// Recordings started from now on wait to begin together.
pub fn hold() -> Held {
    HOLDING.store(true, Ordering::Release);
    Held(())
}

impl Held {
    /// How long before they begin their encoders need to know when.
    pub const AHEAD_NS: i64 = 60_000_000;

    /// They all begin at `at_ns` (Lightair's clock, [`Held::AHEAD_NS`] away or more): each file's first
    /// picture is its first at that time or after, and its sound begins there too.
    pub fn begin(self, at_ns: i64) {
        Self::let_go(at_ns);
        std::mem::forget(self);
    }

    fn let_go(at_ns: i64) {
        HOLDING.store(false, Ordering::Release);
        with(|st| {
            for r in st.recordings.values_mut() {
                if std::mem::take(&mut r.held) {
                    r.video.key_from(at_ns);
                    let _ = r.tx.send(RecMsg::Begin(at_ns));
                }
            }
        });
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        Self::let_go(now_ns() + Self::AHEAD_NS);
    }
}

/// When recording `key`'s first picture is from, once it has one (while it runs).
pub fn recording_began(key: Id) -> Option<Instant> {
    let first = with(|st| st.recordings.get(&key).map(|r| r.first_ns.load(Ordering::Acquire)))?;
    (first != i64::MIN).then(|| crate::clock::instant_of(first))
}

/// Stops every recording Lightair makes itself, all at one moment: the videos, a raw recording's
/// parts and the mixer's sound files hold the same time to the frame.
pub fn stop_recordings() {
    let ids: Vec<Id> = with(|st| running_recordings(st).into_iter().map(|(id, _)| id).collect());
    stop_these(&ids, true);
}

/// Stops only the recordings of `keys`, all at one moment; anything else recording goes on.
pub fn stop_recordings_of(keys: &[Id]) {
    stop_these(keys, false);
}

fn stop_these(keys: &[Id], sound: bool) {
    let running = with(|st| running_recordings(st));
    let these: Vec<_> = running.into_iter().filter(|(id, _)| keys.contains(id)).collect();
    if these.is_empty() {
        return;
    }
    let at = now_ns();
    if sound {
        crate::audio_host::end_multitrack_at(at as u64);
    }
    // (a keyframe there: the pictures before it need none after)
    with(|st| st.recordings.iter().filter(|(id, _)| keys.contains(id)).for_each(|(_, r)| r.video.key_from(at)));
    for (_, tx) in &these {
        let _ = tx.send(RecMsg::End(at));
    }
    // the pictures from before that moment on their way to the encoders get there first (they
    // are flushed one after another, which takes longer for the last)
    std::thread::sleep(LAST_PICTURES);
    with(|st| {
        for (id, _) in these {
            st.stop_recording(id);
        }
    });
}

/// How long a picture may take from its moment to its encoder.
const LAST_PICTURES: Duration = Duration::from_millis(50);

fn running_recordings(st: &State) -> Vec<(Id, Sender<RecMsg>)> {
    st.recordings.iter().filter(|(_, r)| !r.stopping).map(|(id, r)| (*id, r.tx.clone())).collect()
}

/// Pauses or resumes every recording; `None` when none runs here.
pub fn pause_recordings(pause: bool) -> Option<bool> {
    let running = with(|st| running_recordings(st));
    if running.is_empty() {
        return None;
    }
    let at = now_ns();
    // (a keyframe either side: the pictures before a pause need none in it, and it goes on with the first
    // one after)
    with(|st| st.recordings.values().filter(|r| !r.stopping).for_each(|r| r.video.key_from(at)));
    for (canvas, tx) in running {
        let _ = tx.send(RecMsg::Pause(pause, at));
        runtime().update(OutputKey::Recording(canvas), |s| {
            match (s.paused, pause) {
                (false, true) => s.paused_since = Some(Instant::now()),
                (true, false) => s.paused_for += s.paused_since.take().map_or_default(|t| t.elapsed()),
                _ => {}
            }
            s.paused = pause;
        });
    }
    Some(true)
}

/// Every recording goes on in a new file from its next keyframe, but a raw recording's parts, which
/// stay whole. Whether any will.
pub fn split_recordings() -> bool {
    let mut running = with(|st| running_recordings(st));
    running.retain(|(id, _)| !crate::studio_take::is_part(*id));
    for (_, tx) in &running {
        let _ = tx.send(RecMsg::Split);
    }
    !running.is_empty()
}

/// A marker (a chapter) now in every recording. Whether any took it.
pub fn add_marker(name: &str) -> bool {
    let running = with(|st| running_recordings(st));
    let at = now_ns();
    for (canvas, tx) in &running {
        let _ = tx.send(RecMsg::Marker(at, name.to_string()));
        runtime().update(OutputKey::Recording(*canvas), |s| s.markers += 1);
    }
    !running.is_empty()
}

/// Whether Lightair sends to this destination itself: RTMP(S) with H.264, or HEVC over Enhanced
/// RTMP, with Twitch's VOD track too when it has one; SRT and UDP (MPEG-TS) with H.264 or HEVC;
/// WHIP with H.264. AV1 goes over Enhanced RTMP (`av01`) only.
pub fn can_stream(cfg: &StreamConfig) -> bool {
    let server = cfg.server.trim().to_ascii_lowercase();
    let codec = video_codec(&cfg.encoders.video_encoder);
    match StreamProtocol::of(&server) {
        Some(StreamProtocol::Rtmp) => {
            (server.starts_with("rtmp://") || server.starts_with("rtmps://"))
                && matches!(codec, VideoCodec::H264 | VideoCodec::Hevc { .. } | VideoCodec::Av1)
        }
        Some(StreamProtocol::MpegTs) => {
            (server.starts_with("srt://") || server.starts_with("udp://"))
                && matches!(codec, VideoCodec::H264 | VideoCodec::Hevc { .. })
        }
        Some(StreamProtocol::Whip) => codec == VideoCodec::H264,
        None => false,
    }
}

/// Starts sending `canvas`'s program to the destination `cfg.id`; over RTMP with a second sound
/// track on `cfg.vod_mix` when it has one (Twitch's VOD track, in Enhanced RTMP's multitrack
/// audio).
pub fn start_stream(cfg: &StreamConfig, canvas: Id) -> Result<(), String> {
    let key = OutputKey::Stream(cfg.id);
    with(|st| {
        if let Some(s) = st.streams.get(&cfg.id) {
            if !s.stopping.load(Ordering::Acquire) && !s.finished() {
                return Ok(());
            }
            // the last connection to it is still closing: it goes now
            s.abort.store(true, Ordering::Release);
            if let Some(mut s) = st.streams.remove(&cfg.id) {
                for v in s.videos() {
                    st.release_video(&v, s.sub);
                }
                for a in &s.audio {
                    st.release_audio(a, s.sub);
                }
                if let Some(t) = s.watch.take() {
                    let _ = t.join();
                }
            }
        }
        let fail = |why: String| {
            runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
            Err(why)
        };
        let protocol = StreamProtocol::of(&cfg.server);
        let enc = outputs::stream_encoders(&cfg.server, &cfg.encoders);
        let codec = video_codec(&enc.video_encoder);
        let acodec = if protocol == Some(StreamProtocol::Whip) { AudioCodec::Opus } else { AudioCodec::Aac };
        let server = cfg.server.trim().to_string();
        let out = match protocol {
            Some(StreamProtocol::Rtmp) => {
                let bind = match cfg.net.bind_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(ip) => match ip.parse() {
                        Ok(ip) => Some(bind_to(ip)),
                        Err(_) => return fail(format!("{ip} isn't an address to send from.")),
                    },
                    None => None,
                };
                let video = match codec {
                    VideoCodec::Hevc { .. } => RtmpVideo::Hevc,
                    VideoCodec::Av1 => RtmpVideo::Av1,
                    _ => RtmpVideo::Avc,
                };
                let sounds = if cfg.vod_mix.is_some() { 2 } else { 1 };
                let setup = |s: &RtmpSender| {
                    s.audio_config(sound_rate(acodec), CHANNELS as u8);
                    if cfg.vod_mix.is_some() {
                        s.track_audio_config(1, sound_rate(acodec), CHANNELS as u8);
                    }
                    s.set_bitrate(enc.video_bitrate_kbps + enc.audio_bitrate_kbps * sounds);
                };
                let backup = cfg.net.backup.as_ref().filter(|b| !b.server.trim().is_empty());
                let backup = match backup {
                    Some(b) => {
                        let key = if b.key.trim().is_empty() { cfg.key.clone() } else { b.key.clone() };
                        let target = RtmpTarget { url: b.server.trim().to_string(), key, bind: bind.clone() };
                        match RtmpSender::start_with(target, video) {
                            Ok(s) => Some((s, b.after, b.go_back)),
                            Err(e) => return fail(format!("The backup stream: {e}")),
                        }
                    }
                    None => None,
                };
                match RtmpSender::start_with(RtmpTarget { url: server, key: cfg.key.clone(), bind }, video) {
                    Ok(s) => {
                        setup(&s);
                        match backup {
                            Some((b, after, go_back)) => {
                                setup(&b);
                                Out::Failover(Failover::new(s, b, after, go_back))
                            }
                            None => Out::Rtmp(s),
                        }
                    }
                    Err(e) => return fail(e),
                }
            }
            Some(StreamProtocol::MpegTs) if server.to_ascii_lowercase().starts_with("udp://") => {
                let to = match udp_target(&server) {
                    Ok(a) => a,
                    Err(e) => return fail(e),
                };
                let bind = match cfg.net.bind_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(ip) => match ip.parse() {
                        Ok(ip) => Some(bind_to(ip)),
                        Err(_) => return fail(format!("{ip} isn't an address to send from.")),
                    },
                    None => None,
                };
                let socket = match lightair_feed::net::udp_for(&to, bind.as_ref()) {
                    Ok(s) => s,
                    Err(e) => return fail(format!("Couldn't open UDP to {to}: {e}")),
                };
                // blocking: a full send buffer makes the sender thread wait rather than drop
                let _ = socket.set_nonblocking(false);
                if let std::net::SocketAddr::V4(a) = to
                    && a.ip().is_multicast()
                {
                    let _ = socket.set_multicast_ttl_v4(16);
                }
                let ts = if matches!(codec, VideoCodec::Hevc { .. }) { TsCodec::Hevc } else { TsCodec::H264 };
                let mux =
                    Muxer::new(ts, Some(AudioConfig { sample_rate: sound_rate(acodec), channels: CHANNELS as u8 }));
                Out::Udp(Mutex::new(UdpOut { mux, socket, to, sent: 0, dropped: 0, warned: false }))
            }
            Some(StreamProtocol::MpegTs) => {
                let ts = if matches!(codec, VideoCodec::Hevc { .. }) { TsCodec::Hevc } else { TsCodec::H264 };
                let mux =
                    Muxer::new(ts, Some(AudioConfig { sample_rate: sound_rate(acodec), channels: CHANNELS as u8 }));
                // a listener waits for players on its port
                if let Some(l) = &cfg.net.srt_listen {
                    let target = lightair_feed::SrtListenTarget {
                        port: l.port,
                        passphrase: l.passphrase.clone(),
                        latency: Duration::from_millis(l.latency_ms as u64),
                    };
                    match SrtSender::listen(target) {
                        Ok(sender) => Out::Srt(Mutex::new(SrtOut { mux, sender })),
                        Err(e) => return fail(format!("Couldn't start SRT: {e}")),
                    }
                } else {
                    let mut target = match lightair_feed::srt::parse_url(&server) {
                        Ok(t) => t,
                        Err(e) => return fail(e),
                    };
                    if target.stream_id.as_deref().is_none_or(str::is_empty) && !cfg.key.trim().is_empty() {
                        target.stream_id = Some(cfg.key.trim().to_string());
                    }
                    match SrtSender::start(target) {
                        Ok(sender) => Out::Srt(Mutex::new(SrtOut { mux, sender })),
                        Err(e) => return fail(format!("Couldn't start SRT: {e}")),
                    }
                }
            }
            Some(StreamProtocol::Whip) => {
                let token = Some(cfg.key.trim().to_string()).filter(|k| !k.is_empty());
                match WhipSender::start(server, token) {
                    Ok(s) => Out::Whip(Mutex::new(s)),
                    Err(e) => return fail(e),
                }
            }
            None => return fail("Use an rtmp://, rtmps://, srt://, udp:// or https:// (WHIP) address.".into()),
        };
        // B-frames only over RTMP (the SRT and WebRTC senders give no decode times)
        let reorder = enc.bframes && protocol == Some(StreamProtocol::Rtmp) && codec != VideoCodec::Av1;
        // (with adaptive bitrate too: destinations on one encoder follow the slowest connection)
        let video = match st.video_pipe(canvas, &enc, reorder, false, Carry::Stream) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        // the destination's mix, then over RTMP the VOD track's
        let vod = cfg.vod_mix.filter(|_| protocol == Some(StreamProtocol::Rtmp));
        let mut audio: Vec<Arc<AudioPipe>> = Vec::with_capacity(2);
        for mix in std::iter::once(enc.audio_mix).chain(vod) {
            match st.audio_pipe(mix, acodec, enc.audio_bitrate_kbps) {
                Ok(a) => audio.push(a),
                Err(e) => {
                    st.release_video(&video, 0);
                    for a in &audio {
                        st.release_audio(a, 0);
                    }
                    return fail(e);
                }
            }
        }
        let delay = cfg.net.delay.map_or(Duration::ZERO, |(s, _)| Duration::from_secs(s as u64));
        let preserve = cfg.net.delay.filter(|&(s, keep)| s > 0 && keep).map(|_| Preserve { key, delay });
        let (tx, rx) = unbounded();
        let sink: Arc<dyn Sink> = Arc::new(StreamSink { tx: tx.clone(), delay, track: 0, format: Mutex::new(None) });
        if let Some((_, wait_s)) = cfg.reconnect {
            out.set_retry_wait(Duration::from_secs(wait_s as u64));
        }
        let out = Arc::new(out);
        if matches!(*out, Out::Failover(_)) {
            let mut all = FAILOVERS.lock();
            all.retain(|_, o| o.strong_count() > 0);
            all.insert(cfg.id, Arc::downgrade(&out));
        }
        let abort = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let base_ns = now_ns() - 1_000_000_000;
        let pump = {
            let (out, abort, frames) = (out.clone(), abort.clone(), frames.clone());
            std::thread::Builder::new()
                .name("lightair-send".into())
                .spawn(move || pump(rx, out, base_ns, abort, frames, preserve))
        };
        let pump = match pump {
            Ok(p) => p,
            Err(e) => {
                st.release_video(&video, 0);
                for a in &audio {
                    st.release_audio(a, 0);
                }
                return fail(format!("Couldn't start the stream: {e}"));
            }
        };
        let retries = cfg.reconnect.map_or(DEFAULT_RETRIES, |(r, _)| r);
        let delay_s = delay.as_secs() as u32;
        runtime().update(key, |s| {
            *s = OutputStatus { state: OutputState::Starting, retries, delay_s, ..Default::default() }
        });
        let sub = video.subscribe(sink.clone());
        for (track, a) in audio.iter().enumerate() {
            a.subscribe(track, sink.clone(), sub);
        }
        let audio_kbps = audio.iter().map(|a| a.key.kbps).sum();
        // the encoder's set bitrate now: one whose rate changed while live is joined at that rate
        let set_kbps = video.set_kbps.load(Ordering::Acquire);
        let kbps = Arc::new(AtomicU32::new(set_kbps));
        let watch = Watch {
            key,
            out,
            videos: vec![Arc::downgrade(&video)],
            audio: audio.iter().map(Arc::downgrade).collect(),
            sub,
            retries,
            adapt: enc.adaptive.then(|| Adapt::new(set_kbps, vec![vec![0], vec![set_kbps]])),
            audio_kbps,
            kbps: kbps.clone(),
            frames,
            stopping: stopping.clone(),
            abort: abort.clone(),
            pump,
        };
        let watch = std::thread::Builder::new().name("lightair-stream".into()).spawn(move || watch.run()).ok();
        let skipped_base = dropped_of(canvas) + video.skipped.load(Ordering::Relaxed);
        st.streams.insert(
            cfg.id,
            StreamOut {
                video,
                extra: Vec::new(),
                audio,
                sub,
                tx,
                delay,
                stopping,
                abort,
                watch,
                skipped_base,
                kbps: Some(kbps),
            },
        );
        tracing::info!(id = %cfg.id, server = %StreamProtocol::label(&cfg.server), "own outputs: streaming");
        Ok(())
    })
}

/// Stops destination `id` (what its delay holds back still goes, unless `force`).
pub fn stop_stream(id: Id, force: bool) {
    with(|st| st.stop_stream(id, force));
}

pub fn stop_all_streams() {
    with(|st| {
        let ids: Vec<Id> = st.streams.keys().copied().collect();
        for id in ids {
            st.stop_stream(id, false);
        }
    });
}

/// New picture bitrates for running destinations, (destination, kbps): each encoder changes
/// rate at once, with no keyframe. An encoder that also feeds an output not in `changes` (or
/// one at another bitrate) keeps its rate; those destinations take theirs when they start
/// again. Multitrack streams keep their plan's.
pub fn set_stream_bitrates(changes: &[(Id, u32)]) {
    /// One encoder's destinations in `changes`: the bitrate they ask (0: not all the same), their
    /// watches' set bitrates and their outputs.
    struct Change {
        pipe: Arc<VideoPipe>,
        kbps: u32,
        sets: Vec<Arc<AtomicU32>>,
        subs: Vec<u64>,
    }
    with(|st| {
        let mut by_pipe: Vec<Change> = Vec::new();
        for (id, kbps) in changes {
            let Some(s) = st.streams.get(id) else { continue };
            let Some(set) = &s.kbps else { continue };
            if s.stopping.load(Ordering::Acquire) || s.finished() {
                continue;
            }
            let kbps = (*kbps).max(100);
            match by_pipe.iter_mut().find(|c| Arc::ptr_eq(&c.pipe, &s.video)) {
                Some(c) => {
                    if c.kbps != kbps {
                        c.kbps = 0;
                    }
                    c.sets.push(set.clone());
                    c.subs.push(s.sub);
                }
                None => {
                    by_pipe.push(Change { pipe: s.video.clone(), kbps, sets: vec![set.clone()], subs: vec![s.sub] })
                }
            }
        }
        for c in by_pipe {
            let shared = c.pipe.subs.lock().iter().any(|(s, _)| !c.subs.contains(s));
            if c.kbps == 0 || shared {
                tracing::info!("own outputs: a stream's encoder is shared; its bitrate changes when it starts again");
                continue;
            }
            if c.pipe.set_kbps.load(Ordering::Acquire) == c.kbps {
                continue;
            }
            c.pipe.set_bitrate(c.kbps);
            for set in c.sets {
                set.store(c.kbps, Ordering::Release);
            }
        }
    });
}

/// Running destinations grouped by the video encoder they share.
pub fn share_groups() -> Vec<Vec<Id>> {
    with(|st| {
        let mut groups: Vec<(usize, Vec<Id>)> = Vec::new();
        for (id, s) in &st.streams {
            if s.stopping.load(Ordering::Acquire) || s.finished() {
                continue;
            }
            let enc = Arc::as_ptr(&s.video) as usize;
            match groups.iter_mut().find(|(e, _)| *e == enc) {
                Some((_, ids)) => ids.push(*id),
                None => groups.push((enc, vec![*id])),
            }
        }
        groups.into_iter().map(|(_, ids)| ids).collect()
    })
}

/// How many video encoders the destinations use.
pub fn stream_encoder_count() -> usize {
    with(|st| {
        let mut seen: Vec<usize> =
            st.streams.values().flat_map(|s| s.videos()).map(|v| Arc::as_ptr(&v) as usize).collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    })
}

/// Destination `id`'s video encoder (an identity), if Lightair sends it.
pub fn stream_video_encoder(id: Id) -> Option<usize> {
    with(|st| st.streams.get(&id).map(|s| Arc::as_ptr(&s.video) as usize))
}

/// Destination `id`'s sound tracks: the mix each encodes.
pub fn stream_audio_tracks(id: Id) -> Option<Vec<usize>> {
    with(|st| st.streams.get(&id).map(|s| s.audio.iter().map(|a| a.key.mix).collect()))
}

// ---------------------------------------------------------------- multitrack streams

/// What a plan sets for a track beyond [`EncoderConfig`]: its profile and its ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tune {
    profile: H264Profile,
    /// HEVC Main 10.
    main10: bool,
    /// A ceiling over the average when the bitrate isn't constant, kbps.
    peak_kbps: Option<u32>,
    /// Constant quality instead of a bitrate, percent (the plan's CRF).
    quality: Option<u8>,
    /// Spatial adaptive quantisation, when the plan says.
    spatial_aq: Option<bool>,
    /// The plan's scaler picks pixels (`OBS_SCALE_POINT`) rather than averaging them.
    fast_scale: bool,
}

/// A multitrack stream's track: its place on the stream's keyframe beat, and the plan's
/// settings beyond [`EncoderConfig`].
struct TrackSetup {
    gop: Arc<Gop>,
    /// Its canvas's place in the beat.
    place: usize,
    tune: Tune,
}

/// A multitrack stream's track `t`'s encoder settings as the platform planned them (its
/// bitrate, rate control, keyframe interval, B-frames, profile and ceiling, read as OBS's
/// settings for Apple's encoders name them, with their defaults where the plan says nothing; the
/// rest from the destination's), and whether it may reorder frames (B-frames).
fn track_encoder(cfg: &StreamConfig, t: &outputs::MultitrackVideo) -> (EncoderConfig, bool, Tune) {
    let s = &t.settings;
    let number = |k: &str| {
        s.get(k).and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f as u64))
                .or_else(|| v.as_str().and_then(|x| x.trim().parse().ok()))
        })
    };
    let flag = |k: &str| match s.get(k)? {
        serde_json::Value::Bool(b) => Some(*b),
        serde_json::Value::String(x) => Some(x.trim().eq_ignore_ascii_case("true") || x.trim() == "1"),
        v => v.as_u64().map(|n| n > 0),
    };
    let kbps = number("bitrate").map_or(cfg.encoders.video_bitrate_kbps, |b| b as u32);
    let rate_control = s.get("rate_control").and_then(|v| v.as_str()).map(|r| r.trim().to_ascii_uppercase());
    // constant quality (CRF and its kin): Apple's encoders' `quality` (0–100), else a
    // quantiser (`crf`, `cqp`, `icq_quality`: 0–51, lower is better) turned into a quality
    let quality =
        matches!(rate_control.as_deref(), Some("CRF" | "CQ" | "CQP" | "ICQ")).then(|| match number("quality") {
            Some(q) => q.min(100) as u8,
            None => {
                let qp = number("crf").or_else(|| number("cqp")).or_else(|| number("icq_quality")).unwrap_or(23);
                (100 - qp.min(51) * 100 / 51) as u8
            }
        });
    let cbr = quality.is_none() && rate_control.as_deref().is_none_or(|r| r == "CBR");
    // spatial adaptive quantisation: Apple's encoders' `spatial_aq_mode` (-1 or AUTO: theirs,
    // 0 or DISABLED, 1 or ENABLED), or a plain on/off (`spatial_aq`, `psycho_aq`)
    let spatial_aq = match s.get("spatial_aq_mode") {
        Some(serde_json::Value::String(m)) => match m.trim().to_ascii_uppercase().as_str() {
            "DISABLED" | "DISABLE" | "OFF" | "0" => Some(false),
            "ENABLED" | "ENABLE" | "ON" | "1" => Some(true),
            _ => None,
        },
        Some(v) => v.as_i64().and_then(|n| match n {
            0 => Some(false),
            n if n > 0 => Some(true),
            _ => None,
        }),
        None => flag("spatial_aq").or_else(|| flag("psycho_aq")),
    };
    // B-frames unless the plan says none
    let bframes = match s.get("bframes") {
        Some(_) => flag("bframes").unwrap_or(true),
        None => number("bf").is_none_or(|n| n > 0),
    };
    let keyint = number("keyint_sec").filter(|k| *k > 0).map_or(2, |k| k as u32);
    let profile = s.get("profile").and_then(|v| v.as_str()).map(|p| p.trim().to_ascii_lowercase());
    let tune = Tune {
        profile: match profile.as_deref() {
            Some("baseline") => H264Profile::Baseline,
            Some("main") => H264Profile::Main,
            _ => H264Profile::High,
        },
        main10: profile.as_deref() == Some("main10"),
        // an average with a ceiling: the plan's `max_bitrate` when it asks for one
        peak_kbps: (!cbr && flag("limit_bitrate") == Some(true))
            .then(|| number("max_bitrate"))
            .flatten()
            .filter(|m| *m > 0)
            .map(|m| m as u32),
        quality,
        spatial_aq,
        fast_scale: t.scale.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("OBS_SCALE_POINT")),
    };
    let enc = EncoderConfig {
        video_encoder: t.encoder.clone(),
        video_bitrate_kbps: kbps,
        constant_bitrate: cbr,
        bframes,
        keyint_sec: keyint,
        scaled: Some((t.width, t.height)),
        fps_divisor: t.fps_divisor.max(1),
        adaptive: false,
        // the plan's settings, not the destination's own
        advanced: Default::default(),
        keyint_ms: None,
        ..cfg.encoders.clone()
    };
    (enc, bframes, tune)
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

/// What a multitrack stream's tracks counted when each one's last IDR went out.
#[derive(Debug, Clone, Copy)]
struct BpmMark {
    rendered: u32,
    lagged: u32,
    dropped: u64,
    /// Every track's encoded frames together.
    output: u64,
    fed: u64,
    skipped: u32,
    encoded: u64,
}

/// A multitrack stream's broadcast performance metrics, put in front of every track's IDRs.
struct Bpm {
    tracks: Vec<Weak<VideoPipe>>,
    hevc: Vec<bool>,
    last: Vec<Option<BpmMark>>,
}

impl Bpm {
    fn mark(&self, track: usize, dropped: u64) -> Option<BpmMark> {
        let (_, _, rendered, lagged) = crate::program::frame_stats();
        let pipes: Vec<Arc<VideoPipe>> = self.tracks.iter().filter_map(Weak::upgrade).collect();
        let p = self.tracks.get(track)?.upgrade()?;
        Some(BpmMark {
            rendered,
            lagged,
            dropped,
            output: pipes.iter().map(|p| p.encoder.packets()).sum(),
            fed: p.fed.load(Ordering::Relaxed),
            skipped: p.skipped.load(Ordering::Relaxed),
            encoded: p.encoder.packets(),
        })
    }

    /// The messages for track `track`'s IDR going out now: what was counted since its last one
    /// (zeros the first time). `dropped`: what the connection has dropped so far.
    fn messages(&mut self, track: usize, dropped: u64) -> Vec<u8> {
        use lightair_feed::bpm::{RenditionCounts, SessionCounts};
        let Some(now) = self.mark(track, dropped) else { return Vec::new() };
        let d = |a: u64, b: u64| a.saturating_sub(b).min(u32::MAX as u64) as u32;
        let (session, rendition) = match self.last.get(track).copied().flatten() {
            Some(was) => (
                SessionCounts {
                    rendered: now.rendered.saturating_sub(was.rendered),
                    lagged: now.lagged.saturating_sub(was.lagged),
                    dropped: d(now.dropped, was.dropped),
                    output: d(now.output, was.output),
                },
                RenditionCounts {
                    input: d(now.fed, was.fed),
                    skipped: now.skipped.saturating_sub(was.skipped),
                    output: d(now.encoded, was.encoded),
                },
            ),
            None => Default::default(),
        };
        if let Some(l) = self.last.get_mut(track) {
            *l = Some(now);
        }
        let hevc = self.hevc.get(track).copied().unwrap_or(false);
        lightair_feed::bpm::sei_nals(hevc, std::time::SystemTime::now(), session, rendition)
    }
}

/// Hands a multitrack destination's packets to its sender, each when its delay is up, in
/// decode time order across its tracks (a packet goes once every picture and sound track has
/// reached its time, or after half a second), every IDR with the broadcast performance metrics
/// in front. `tracks`: its picture tracks; `sounds`: its sound tracks.
#[allow(clippy::too_many_arguments)] // the pump's channel, sender, clock, flags and tracks
fn pump_tracks(
    rx: Receiver<(Instant, Item)>,
    out: Arc<Out>,
    base_ns: i64,
    abort: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    tracks: usize,
    sounds: usize,
    mut bpm: Bpm,
) {
    const HOLD: Duration = Duration::from_millis(500);
    let us = |ns: i64| ((ns - base_ns).max(0) / 1000) as u64;
    // per source (each picture track, then each sound track): the latest decode time come
    let mut latest: Vec<Option<i64>> = vec![None; tracks + sounds.max(1)];
    // (decode time, order come, when come, the packet)
    let mut held: Vec<(i64, u64, Instant, Item)> = Vec::new();
    let mut order = 0u64;
    let mut ending = false;
    'run: loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok((due, item)) => {
                loop {
                    if abort.load(Ordering::Acquire) {
                        break 'run;
                    }
                    let now = Instant::now();
                    if due <= now {
                        break;
                    }
                    std::thread::sleep((due - now).min(Duration::from_millis(50)));
                }
                let (source, dts) = match &item {
                    Item::Format(track, format) => {
                        out.parameter_sets(*track, format);
                        continue;
                    }
                    Item::Video(track, p) => (*track as usize, p.dts),
                    Item::Audio(track, p) => (tracks + *track as usize, p.dts),
                    Item::End => {
                        ending = true;
                        (usize::MAX, 0)
                    }
                };
                if let Some(l) = latest.get_mut(source) {
                    *l = Some(l.map_or(dts, |was| was.max(dts)));
                    held.push((dts, order, Instant::now(), item));
                    order += 1;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => ending = true,
        }
        if abort.load(Ordering::Acquire) {
            break;
        }
        // what can go: up to the time every source has reached, and whatever waited too long
        let mut floor =
            if ending { i64::MAX } else { latest.iter().map(|l| l.unwrap_or(i64::MIN)).min().unwrap_or(i64::MIN) };
        if let Some(waited) = held.iter().filter(|h| h.2.elapsed() >= HOLD).map(|h| h.0).max() {
            floor = floor.max(waited);
        }
        held.sort_by_key(|h| (h.0, h.1));
        let ready = held.iter().take_while(|h| h.0 <= floor).count();
        for (_, _, _, item) in held.drain(..ready) {
            match item {
                Item::Video(track, p) => {
                    let p = if p.key {
                        let mut data = bpm.messages(track as usize, out.stats().dropped);
                        data.extend_from_slice(&p.data);
                        Arc::new(Pkt { data, pts: p.pts, dts: p.dts, key: true })
                    } else {
                        p
                    };
                    out.video(track, &p, us(p.pts), us(p.dts));
                    if track == 0 {
                        frames.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Item::Audio(track, p) => out.audio(track, &p.data, us(p.pts)),
                Item::Format(..) | Item::End => {}
            }
        }
        if ending {
            break;
        }
    }
}

/// The bitrate table of a multitrack stream for adaptive bitrate: each level's bitrate for every
/// picture track, lowest first, from the plan's JSON (`[track][level]`, every track the same
/// number of levels). `None` when it doesn't read so.
fn bitrate_levels(table: &str, tracks: usize) -> Option<Vec<Vec<u32>>> {
    let per_track: Vec<Vec<u64>> = serde_json::from_str(table).ok()?;
    let levels = per_track.first()?.len();
    if per_track.len() != tracks || levels == 0 || per_track.iter().any(|t| t.len() != levels) {
        return None;
    }
    let level = |i: usize| per_track.iter().map(|t| t[i].min(u32::MAX as u64) as u32).collect();
    Some((0..levels).map(level).collect())
}

/// The kbps of one of a plan's sound tracks (its settings' `bitrate`), else `default`.
fn plan_audio_kbps(settings: &serde_json::Value, default: u32) -> u32 {
    let b = settings.get("bitrate");
    b.and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|x| x.trim().parse().ok())))
        .filter(|k| *k > 0)
        .map_or(default, |k| k as u32)
}

/// Sound tracks a stream carries at most (six mixes).
const MAX_SOUND_TRACKS: usize = 6;

/// Starts destination `cfg.id` as several encodes in one RTMP connection (Enhanced
/// Broadcasting), as `plan` says: video track *i* made from canvas `canvases[i]`, scaled to its
/// size, at its rate, bitrate and profile, every track's keyframes together; the plan's live
/// sound tracks on the destination's mix, then its VOD track on `cfg.vod_mix` (when the
/// destination has one), each at its own bitrate. With adaptive bitrate on, the tracks' total
/// follows the connection, shared out by the plan's bitrate table (or in proportion without
/// one). `cfg.server` and `cfg.key` are the plan's ingest and key.
pub fn start_multitrack_stream(cfg: &StreamConfig, plan: &outputs::Multitrack, canvases: &[Id]) -> Result<(), String> {
    let key = OutputKey::Stream(cfg.id);
    with(|st| {
        if let Some(s) = st.streams.get(&cfg.id) {
            if !s.stopping.load(Ordering::Acquire) && !s.finished() {
                return Ok(());
            }
            // the last connection to it is still closing: it goes now
            s.abort.store(true, Ordering::Release);
            if let Some(mut s) = st.streams.remove(&cfg.id) {
                for v in s.videos() {
                    st.release_video(&v, s.sub);
                }
                for a in &s.audio {
                    st.release_audio(a, s.sub);
                }
                if let Some(t) = s.watch.take() {
                    let _ = t.join();
                }
            }
        }
        let fail = |why: String| {
            runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
            Err(why)
        };
        let server = cfg.server.trim().to_string();
        let lower = server.to_ascii_lowercase();
        if !(lower.starts_with("rtmp://") || lower.starts_with("rtmps://")) {
            return fail("Enhanced Broadcasting goes over RTMP or RTMPS.".into());
        }
        if plan.video.is_empty() || plan.audio.is_empty() || canvases.len() != plan.video.len() {
            return fail("The platform's plan has no video or audio to send.".into());
        }
        if plan.video.len() > 255 {
            return fail("The platform's plan has more video tracks than a stream can carry.".into());
        }
        if let Some(t) =
            plan.video.iter().find(|t| !matches!(video_codec(&t.encoder), VideoCodec::H264 | VideoCodec::Hevc { .. }))
        {
            return fail(format!("The platform's plan asks for an encoder Lightair doesn't have ({}).", t.encoder));
        }
        let encoders: Vec<(EncoderConfig, bool, Tune)> = plan.video.iter().map(|t| track_encoder(cfg, t)).collect();
        // the canvases in the stream, each with the frames its tracks all take (a keyframe can
        // only fall on those), and each track's canvas among them
        let mut beats: Vec<(Id, i64)> = Vec::new();
        let mut places = Vec::with_capacity(canvases.len());
        for (canvas, (enc, ..)) in canvases.iter().zip(&encoders) {
            let divisor = enc.fps_divisor.max(1) as i64;
            match beats.iter().position(|(c, _)| c == canvas) {
                Some(i) => {
                    let step = beats[i].1;
                    beats[i].1 = step / gcd(step, divisor) * divisor;
                    places.push(i);
                }
                None => {
                    places.push(beats.len());
                    beats.push((*canvas, divisor));
                }
            }
        }
        let keyint = encoders.first().map_or(2, |(e, ..)| e.keyint_sec);
        let gop = Arc::new(Gop::new(keyint, &beats.iter().map(|(_, step)| *step).collect::<Vec<_>>()));
        // the encoders: each track's own
        let mut videos: Vec<Arc<VideoPipe>> = Vec::with_capacity(encoders.len());
        for ((canvas, (enc, reorder, tune)), place) in canvases.iter().zip(&encoders).zip(&places) {
            let track = TrackSetup { gop: gop.clone(), place: *place, tune: *tune };
            match st.video_pipe_in(*canvas, enc, *reorder, true, Carry::Stream, Some(track)) {
                Ok(v) => videos.push(v),
                Err(e) => {
                    for v in &videos {
                        st.release_video(v, 0);
                    }
                    return fail(e);
                }
            }
        }
        // the sound: the plan's live tracks on the destination's mix, then the VOD track's on
        // its own mix (Twitch's archive sound), each at the plan's bitrate
        let default_kbps = cfg.encoders.audio_bitrate_kbps;
        let live = plan.audio.iter().map(|a| (cfg.encoders.audio_mix, plan_audio_kbps(a, default_kbps)));
        let vod = cfg.vod_mix.into_iter().flat_map(|mix| plan.vod_audio.iter().map(move |a| (mix, a)));
        let wanted: Vec<(usize, u32)> =
            live.chain(vod.map(|(mix, a)| (mix, plan_audio_kbps(a, default_kbps)))).collect();
        if wanted.len() > MAX_SOUND_TRACKS {
            tracing::warn!(id = %cfg.id, tracks = wanted.len(), "own outputs: the plan's sound tracks after the sixth are left out");
        }
        let mut audio: Vec<Arc<AudioPipe>> = Vec::with_capacity(wanted.len());
        for (mix, kbps) in wanted.into_iter().take(MAX_SOUND_TRACKS) {
            match st.audio_pipe(mix, AudioCodec::Aac, kbps) {
                Ok(a) => audio.push(a),
                Err(e) => {
                    for v in &videos {
                        st.release_video(v, 0);
                    }
                    for a in &audio {
                        st.release_audio(a, 0);
                    }
                    return fail(e);
                }
            }
        }
        let release = |st: &mut State| {
            for v in &videos {
                st.release_video(v, 0);
            }
            for a in &audio {
                st.release_audio(a, 0);
            }
        };
        // the connection: every track described as it's encoded
        let bind = match cfg.net.bind_ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(ip) => match ip.parse() {
                Ok(ip) => Some(bind_to(ip)),
                Err(_) => {
                    release(st);
                    return fail(format!("{ip} isn't an address to send from."));
                }
            },
            None => None,
        };
        let tracks: Vec<RtmpTrack> = videos
            .iter()
            .map(|v| {
                let canvas = *v.canvas.lock();
                let (num, den) = canvas_shape(canvas).map_or((30, 1), |(_, _, n, d)| (n, d));
                RtmpTrack {
                    codec: if matches!(v.key.codec, VideoCodec::Hevc { .. }) {
                        RtmpVideo::Hevc
                    } else {
                        RtmpVideo::Avc
                    },
                    width: v.key.width,
                    height: v.key.height,
                    fps: num as f64 / (den.max(1) as f64 * v.key.divisor as f64),
                    kbps: v.key.kbps,
                }
            })
            .collect();
        let video_kbps = tracks.iter().map(|t| t.kbps).sum::<u32>();
        let audio_kbps = audio.iter().map(|a| a.key.kbps).sum::<u32>();
        let sounds: Vec<RtmpAudioTrack> = audio
            .iter()
            .map(|a| RtmpAudioTrack {
                kbps: a.key.kbps,
                sample_rate: sound_rate(a.key.codec),
                channels: CHANNELS as u8,
            })
            .collect();
        let info = RtmpTracks { video: tracks, audio: sounds };
        let sender = match RtmpSender::start_multitrack(RtmpTarget { url: server, key: cfg.key.clone(), bind }, info) {
            Ok(s) => s,
            Err(e) => {
                release(st);
                return fail(e);
            }
        };
        for (track, a) in audio.iter().enumerate() {
            sender.track_audio_config(track, sound_rate(a.key.codec), CHANNELS as u8);
        }
        sender.set_bitrate(video_kbps + audio_kbps);
        // adaptive bitrate: the plan's table when it has one for every track (else in
        // proportion); a table that doesn't read leaves the bitrate fixed
        let adapt = if cfg.encoders.adaptive {
            let full: Vec<u32> = videos.iter().map(|v| v.key.kbps).collect();
            match plan.bitrate_table.as_deref() {
                None => Some(Adapt::new(video_kbps, vec![vec![0; full.len()], full])),
                Some(table) => match bitrate_levels(table, videos.len()) {
                    Some(levels) => Some(Adapt::new(video_kbps, levels)),
                    None => {
                        tracing::warn!(id = %cfg.id, "own outputs: the plan's bitrate table doesn't read; the bitrate stays fixed");
                        None
                    }
                },
            }
        } else {
            None
        };
        let out = Arc::new(Out::Multi(sender));
        if let Some((_, wait_s)) = cfg.reconnect {
            out.set_retry_wait(Duration::from_secs(wait_s as u64));
        }
        // (the cutoff point isn't preserved here: a multitrack stream's tracks are interleaved
        // by decode time across canvases, which a replay from one track's keyframe would break)
        let delay = cfg.net.delay.map_or(Duration::ZERO, |(s, _)| Duration::from_secs(s as u64));
        let (tx, rx) = unbounded();
        let abort = Arc::new(AtomicBool::new(false));
        let stopping = Arc::new(AtomicBool::new(false));
        let frames = Arc::new(AtomicU64::new(0));
        let base_ns = now_ns() - 1_000_000_000;
        let bpm = Bpm {
            tracks: videos.iter().map(Arc::downgrade).collect(),
            hevc: videos.iter().map(|v| matches!(v.key.codec, VideoCodec::Hevc { .. })).collect(),
            last: vec![None; videos.len()],
        };
        let pump = {
            let (out, abort, frames, n, sounds) =
                (out.clone(), abort.clone(), frames.clone(), videos.len(), audio.len());
            std::thread::Builder::new()
                .name("lightair-send".into())
                .spawn(move || pump_tracks(rx, out, base_ns, abort, frames, n, sounds, bpm))
        };
        let pump = match pump {
            Ok(p) => p,
            Err(e) => {
                release(st);
                return fail(format!("Couldn't start the stream: {e}"));
            }
        };
        let retries = cfg.reconnect.map_or(DEFAULT_RETRIES, |(r, _)| r);
        let delay_s = delay.as_secs() as u32;
        runtime().update(key, |s| {
            *s = OutputStatus { state: OutputState::Starting, retries, delay_s, ..Default::default() }
        });
        let sub = next_id();
        for (i, v) in videos.iter().enumerate() {
            let sink: Arc<dyn Sink> =
                Arc::new(StreamSink { tx: tx.clone(), delay, track: i as u8, format: Mutex::new(None) });
            if i == 0 {
                for (track, a) in audio.iter().enumerate() {
                    a.subscribe(track, sink.clone(), sub);
                }
            }
            v.subscribe_as(sub, sink);
        }
        // every track set up: their first keyframes come together
        gop.ready.store(true, Ordering::Release);
        let watch = Watch {
            key,
            out,
            videos: videos.iter().map(Arc::downgrade).collect(),
            audio: audio.iter().map(Arc::downgrade).collect(),
            sub,
            retries,
            adapt,
            audio_kbps,
            kbps: Arc::new(AtomicU32::new(0)),
            frames,
            stopping: stopping.clone(),
            abort: abort.clone(),
            pump,
        };
        let watch = std::thread::Builder::new().name("lightair-stream".into()).spawn(move || watch.run()).ok();
        let mut videos = videos.into_iter();
        let Some(video) = videos.next() else { return fail("The platform's plan has no video to send.".into()) };
        let skipped_base = dropped_of(*video.canvas.lock()) + video.skipped.load(Ordering::Relaxed);
        tracing::info!(id = %cfg.id, server = %StreamProtocol::label(&cfg.server), tracks = plan.video.len(),
            sound_tracks = audio.len(), "own outputs: streaming several encodes in one connection");
        st.streams.insert(
            cfg.id,
            StreamOut {
                video,
                extra: videos.collect(),
                audio,
                sub,
                tx,
                delay,
                stopping,
                abort,
                watch,
                skipped_base,
                kbps: None,
            },
        );
        Ok(())
    })
}

/// Starts `canvas`'s replay buffer (`cfg.canvas` keys it).
pub fn start_clips(cfg: &ClipsConfig, canvas: Id) -> Result<(), String> {
    let key = OutputKey::Clips(cfg.canvas);
    with(|st| {
        if st.clips.contains_key(&cfg.canvas) {
            return Ok(());
        }
        std::fs::create_dir_all(&cfg.folder).map_err(|e| format!("Can't create the clips folder: {e}"))?;
        let fail = |why: String| {
            runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
            Err(why)
        };
        let enc = &cfg.encoders;
        let video = match st.video_pipe(canvas, enc, enc.bframes, false, Carry::File { range: None }) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        let audio = match st.audio_pipe(enc.audio_mix, AudioCodec::Aac, enc.audio_bitrate_kbps) {
            Ok(a) => a,
            Err(e) => {
                st.release_video(&video, 0);
                return fail(e);
            }
        };
        let sink = Arc::new(ClipSink {
            ring: Mutex::new(Ring { video: VecDeque::new(), audio: VecDeque::new(), format: None }),
            keep_ns: cfg.seconds.max(1) as i64 * 1_000_000_000,
        });
        let audio_format = audio.format_now();
        let sub = video.subscribe(sink.clone());
        audio.subscribe(0, sink.clone(), sub);
        runtime().update(key, |s| {
            *s = OutputStatus { state: OutputState::Active { since: Instant::now() }, ..Default::default() }
        });
        st.clips.insert(
            cfg.canvas,
            ClipsOut { video, audio, sub, sink, folder: cfg.folder.clone(), label: cfg.label.clone(), audio_format },
        );
        Ok(())
    })
}

pub fn stop_clips(canvas: Option<Id>) {
    with(|st| {
        let ids: Vec<Id> = match canvas {
            Some(c) => vec![c],
            None => st.clips.keys().copied().collect(),
        };
        for id in ids {
            st.stop_clips(id);
        }
    });
}

pub fn clips_canvases() -> Vec<Id> {
    with(|st| st.clips.keys().copied().collect())
}

/// Saves the last N seconds of every replay buffer as a clip each (written on threads of their
/// own). How many buffers had something to save.
pub fn save_clip() -> usize {
    with(|st| {
        let mut saved = 0;
        for (canvas, c) in &st.clips {
            let (video, audio, format) = {
                let r = c.sink.ring.lock();
                (
                    r.video.iter().cloned().collect::<Vec<_>>(),
                    r.audio.iter().cloned().collect::<Vec<_>>(),
                    r.format.clone(),
                )
            };
            let Some(format) = format.filter(|_| !video.is_empty()) else { continue };
            let ext = if format.codec.is_nal() { "mp4" } else { "mov" };
            let path = stamped_path(&c.folder, "Clip", c.label.as_deref(), ext);
            let (canvas, af) = (*canvas, c.audio_format.clone());
            let spawned = std::thread::Builder::new()
                .name("lightair-clip".into())
                .spawn(move || write_clip(canvas, path, video, audio, format, af));
            if spawned.is_ok() {
                saved += 1;
            }
        }
        saved
    })
}

/// The stats sampler: sizes and skipped frames for the interface, and finished outputs and
/// unused encoders let go.
pub fn sample() {
    static STEP: AtomicU32 = AtomicU32::new(1);
    let step = parts_keep_one_in();
    let was = STEP.swap(step, Ordering::Relaxed);
    if was != step {
        tracing::info!(was, now = step, "own outputs: the media engine is shared: the parts keep one picture in");
    }
    with(|st| {
        st.cleanup();
        for (canvas, r) in &st.recordings {
            let skipped = (dropped_of(*r.video.canvas.lock()) + r.video.skipped.load(Ordering::Relaxed))
                .saturating_sub(r.skipped_base);
            let bytes = r.bytes.load(Ordering::Relaxed);
            let frames = r.frames.load(Ordering::Relaxed);
            let stopping = r.stopping;
            // packets waiting for the disk: a few seconds' worth means it can't keep up
            let queued = r.tx.len();
            runtime().update(OutputKey::Recording(*canvas), |s| {
                if queued > 600 {
                    s.write_behind = true;
                } else if queued < 100 {
                    s.write_behind = false;
                }
                if !stopping {
                    s.bytes = bytes;
                }
                s.total_frames = frames.min(i32::MAX as u64) as i32;
                s.encoder_skipped = skipped;
            });
        }
        for (id, s) in &st.streams {
            let skipped = (dropped_of(*s.video.canvas.lock()) + s.video.skipped.load(Ordering::Relaxed))
                .saturating_sub(s.skipped_base);
            runtime().update(OutputKey::Stream(*id), |st| st.encoder_skipped = skipped);
        }
    });
}

// ---------------------------------------------------------------- the virtual camera

/// The virtual camera's sink and the pictures it takes: the canvas's own size in BGRA for the
/// camera extension (macOS); the camera's 1080p in NV12 for Lightair's camera (Windows).
#[cfg(target_os = "macos")]
mod camera {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::TapControl;
    pub use crate::vcam_mac::{FPS, Sink};
    pub const SIZE: Option<(u32, u32)> = None;
    pub const FORMAT: super::TapFormat = super::TapFormat::Bgra;

    /// Follows what the apps reading the camera want, a few times a second: nothing copied while
    /// none reads, and pictures at the size they chose when that's smaller than the canvas (the
    /// canvas's shape kept: the extension letterboxes whatever doesn't fit). Stops when dropped.
    pub struct Follow {
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Follow {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// The canvas's size, shrunk to fit inside `wanted` (never grown).
    fn fit((cw, ch): (u32, u32), (ww, wh): (u32, u32)) -> (u32, u32) {
        if cw <= ww && ch <= wh || cw == 0 || ch == 0 {
            return (cw, ch);
        }
        let k = (ww as f64 / cw as f64).min(wh as f64 / ch as f64);
        ((cw as f64 * k).round() as u32, (ch as f64 * k).round() as u32)
    }

    pub fn follow(sink: &Sink, control: Arc<TapControl>, canvas: (u32, u32)) -> Option<Follow> {
        let watch = sink.watch();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let thread = std::thread::Builder::new()
            .name("lightair-camera-watch".into())
            .spawn(move || {
                let mut last = None;
                while !quit.load(Ordering::Relaxed) {
                    let wanted = watch.wanted();
                    if wanted != last {
                        // a camera that doesn't say (an older extension): everything, as before
                        let (paused, size) =
                            wanted.map_or((false, None), |w| (w.readers == 0, Some(fit(canvas, w.size))));
                        control.paused.store(paused, Ordering::Relaxed);
                        *control.size.lock() = size;
                        tracing::debug!(?wanted, "virtual camera: what the apps reading it want");
                        last = wanted;
                    }
                    for _ in 0..5 {
                        if quit.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            })
            .ok()?;
        Some(Follow { stop, thread: Some(thread) })
    }
}

#[cfg(windows)]
mod camera {
    use super::{Picture, TapFormat};
    pub use crate::vcam::win::{FPS, SIZE};
    /// BT.709, limited range, as the camera's media type says (the streams' rule).
    pub const FORMAT: TapFormat = TapFormat::Nv12(lightair_encode::Color::BT709);

    /// Lightair's Windows camera always takes its own size.
    pub struct Follow;

    pub fn follow(_: &Sink, _: std::sync::Arc<super::TapControl>, _: (u32, u32)) -> Option<Follow> {
        None
    }

    /// Lightair's camera, given the tap's pictures.
    pub struct Sink(crate::vcam::win::Sink);

    impl Sink {
        pub fn open() -> Result<Sink, String> {
            crate::vcam::win::Sink::open().map(Sink)
        }

        pub fn send(&mut self, picture: &Picture<'_>, pts_ns: i64) {
            if picture.format == FORMAT {
                self.0.send(picture.data, picture.stride, (picture.width, picture.height), pts_ns);
            }
        }
    }
}

/// Starts the virtual camera on `canvas`'s compositor frames: copied into buffers of its own
/// and queued on the camera extension's sink stream (the canvas's size, BGRA, at most the
/// camera's rate). Its status is `OutputKey::VirtualCamera`'s.
pub fn start_virtual_camera(canvas: Id) -> Result<(), String> {
    let key = OutputKey::VirtualCamera;
    if with(|st| st.camera.is_some()) {
        return Ok(());
    }
    let fail = |why: String| {
        runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
        Err(why)
    };
    runtime().update(key, |s| *s = OutputStatus { state: OutputState::Starting, ..Default::default() });
    let Some(shape) = canvas_shape(canvas) else { return fail("The canvas isn't ready yet.".into()) };
    let mut camera = match camera::Sink::open() {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let control = Arc::new(TapControl::default());
    let follow = camera::follow(&camera, control.clone(), (shape.0, shape.1));
    let send: TapFn = Box::new(move |picture, pts| camera.send(picture, pts));
    match add_tap_on(canvas, shape, camera::SIZE, Some(camera::FPS), camera::FORMAT, Some(control), send) {
        Ok(id) => {
            with(|st| {
                st.camera = Some(id);
                st.camera_follow = follow;
            });
            runtime().update(key, |s| s.state = OutputState::Active { since: Instant::now() });
            tracing::info!(%canvas, "own outputs: the virtual camera shows the compositor's frames");
            Ok(())
        }
        Err(e) => fail(e),
    }
}

/// Starts the virtual camera on one scene (`scene`, laid out in `canvas`) drawn by `canvas`'s
/// compositor for the camera alone, at the canvas's size, whatever is on air. Its status is
/// `OutputKey::VirtualCamera`'s.
pub fn start_virtual_camera_scene(scene: Id, canvas: Id) -> Result<(), String> {
    let key = OutputKey::VirtualCamera;
    if with(|st| st.camera.is_some()) {
        return Ok(());
    }
    let fail = |why: String| {
        runtime().update(key, |s| s.state = OutputState::Failed(why.clone()));
        Err(why)
    };
    runtime().update(key, |s| *s = OutputStatus { state: OutputState::Starting, ..Default::default() });
    let Some(shape) = canvas_shape(canvas) else { return fail("The canvas isn't ready yet.".into()) };
    let mut camera = match camera::Sink::open() {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let feed = Id::new();
    let control = Arc::new(TapControl::default());
    let follow = camera::follow(&camera, control.clone(), (shape.0, shape.1));
    let send: TapFn = Box::new(move |picture, pts| camera.send(picture, pts));
    match add_tap_on(feed, shape, camera::SIZE, Some(camera::FPS), camera::FORMAT, Some(control), send) {
        Ok(id) => {
            crate::program::add_scene_target(crate::program::SceneTarget {
                key: feed,
                scene,
                canvas,
                fps: (shape.2, shape.3),
                sheet: None,
            });
            with(|st| {
                st.camera = Some(id);
                st.camera_scene = Some(feed);
                st.camera_follow = follow;
            });
            runtime().update(key, |s| s.state = OutputState::Active { since: Instant::now() });
            tracing::info!(%scene, %canvas, "own outputs: the virtual camera shows one scene drawn by the compositor");
            Ok(())
        }
        Err(e) => fail(e),
    }
}

/// Stops the virtual camera Lightair sends itself; false when it wasn't running here.
pub fn stop_virtual_camera() -> bool {
    // Dropped here, so the follow thread (macOS) stops before the feed goes.
    let _ = with(|st| st.camera_follow.take());
    if let Some(feed) = with(|st| st.camera_scene.take()) {
        crate::program::remove_scene_target(feed);
    }
    let Some(id) = with(|st| st.camera.take()) else { return false };
    runtime().update(OutputKey::VirtualCamera, |s| {
        if s.state.is_running() {
            s.state = OutputState::Stopping
        }
    });
    remove_tap(id);
    runtime().update(OutputKey::VirtualCamera, |s| s.state = OutputState::Idle);
    true
}

// ---------------------------------------------------------------- the program for guests

/// Where the program's pictures for guests go: Annex B (SPS and PPS before each keyframe), a
/// keyframe or not, its time (ns). Called on the encoder's thread; never blocks.
pub type GuestPictures = Arc<dyn Fn(&[u8], bool, i64) + Send + Sync>;
/// Whether a guest asked for a keyframe since it was last asked (taken).
pub type GuestKeyframe = Arc<dyn Fn() -> bool + Send + Sync>;

/// Guests' frame rate at most.
const GUESTS_FPS: f64 = 30.0;

/// The program's encoder for guests and its output on it.
struct GuestsOut {
    video: Arc<VideoPipe>,
    sub: u64,
}

struct GuestsSink {
    to: GuestPictures,
    keyframe: GuestKeyframe,
    video: Weak<VideoPipe>,
    /// The Annex B picture being put together (kept, so it isn't allocated each time).
    out: Mutex<Vec<u8>>,
}

impl Sink for GuestsSink {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>) {
        // a guest who joined or lost the picture: the next frame is a keyframe
        if (self.keyframe)()
            && let Some(v) = self.video.upgrade()
        {
            v.ask_keyframe();
        }
        let mut out = self.out.lock();
        out.clear();
        if packet.key {
            for p in &format.parameter_sets {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(p);
            }
        }
        let mut rest = packet.data.as_slice();
        while rest.len() >= 4 {
            let n = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            let Some(nal) = rest.get(4..4 + n) else { break };
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(nal);
            rest = &rest[4 + n..];
        }
        (self.to)(&out, packet.key, packet.pts);
    }

    fn audio(&self, _track: usize, _packet: &Arc<Pkt>) {}
}

/// The size guests get for a `w`×`h` canvas: its shape, within `long`×`short` (standing up
/// too), never larger than the canvas; even.
fn guests_size(w: u32, h: u32, (long_most, short_most): (u32, u32)) -> (u32, u32) {
    let (long, short) = (w.max(h).max(1) as f64, w.min(h).max(1) as f64);
    let scale = (long_most as f64 / long).min(short_most as f64 / short).min(1.0);
    let even = |v: f64| ((v * scale).round() as u32).max(2) & !1;
    (even(w as f64), even(h as f64))
}

/// Starts version `version` (0 or 1) of the program for guests on `canvas`: within `size` (the
/// long side and the short), at `kbps` (H.264 constrained baseline, no B-frames, a keyframe every
/// 2 s and whenever `keyframe` says a guest asked). Its pictures go to `to`. Its own encoder,
/// never shared with an output's.
pub fn start_guest_return(
    version: usize,
    canvas: Id,
    size: (u32, u32),
    kbps: u32,
    to: GuestPictures,
    keyframe: GuestKeyframe,
) -> Result<(), String> {
    with(|st| {
        let Some(slot) = st.guests.get(version) else { return Err("no such version".into()) };
        if slot.is_some() {
            return Ok(());
        }
        let (w, h, num, den) = canvas_shape(canvas).ok_or_else(|| "The canvas isn't ready yet.".to_string())?;
        let fps = num as f64 / den.max(1) as f64;
        let enc = EncoderConfig {
            video_encoder: "h264".into(),
            video_bitrate_kbps: kbps,
            audio_encoder: "aac".into(),
            audio_bitrate_kbps: 0,
            constant_bitrate: false,
            bframes: false,
            keyint_sec: 2,
            scaled: Some(guests_size(w, h, size)),
            audio_mix: 0,
            adaptive: false,
            fps_divisor: (fps / GUESTS_FPS).ceil().max(1.0) as u32,
            ten_bit: false,
            advanced: lightair_model::EncoderAdvanced {
                profile: Some(VideoProfile::Baseline),
                bframes: Some(0),
                ..Default::default()
            },
            keyint_ms: None,
            prores: Default::default(),
            alpha: false,
        };
        let video = st.video_pipe(canvas, &enc, false, true, Carry::Stream)?;
        let sink: Arc<dyn Sink> =
            Arc::new(GuestsSink { to, keyframe, video: Arc::downgrade(&video), out: Mutex::new(Vec::new()) });
        let sub = video.subscribe(sink);
        tracing::info!(%canvas, version, width = video.key.width, height = video.key.height, divisor = video.key.divisor, kbps,
            "own outputs: the program for guests is encoded");
        st.guests[version] = Some(GuestsOut { video, sub });
        Ok(())
    })
}

/// Stops version `version` of the program for guests (no guest takes it).
pub fn stop_guest_return(version: usize) {
    with(|st| {
        if let Some(g) = st.guests.get_mut(version).and_then(Option::take) {
            st.release_video(&g.video, g.sub);
            tracing::info!(version, "own outputs: the program for guests stopped");
        }
    });
}

// ---------------------------------------------------------------- the RTSP server

/// The RTSP server's encoders and what it hands their packets to.
struct RtspOut {
    video: Arc<VideoPipe>,
    audio: Arc<AudioPipe>,
    sub: u64,
}

struct RtspSink {
    /// The time RTP's clocks start from.
    base_ns: i64,
    format: Mutex<Option<Arc<VideoFormat>>>,
    video: Weak<VideoPipe>,
}

impl Sink for RtspSink {
    fn video(&self, packet: &Arc<Pkt>, format: &Arc<VideoFormat>) {
        {
            let mut f = self.format.lock();
            if f.as_ref().is_none_or(|x| !Arc::ptr_eq(x, format)) {
                *f = Some(format.clone());
                crate::rtsp::own_parameter_sets(&format.parameter_sets);
            }
        }
        // a player that has just pressed play starts at the next keyframe
        if crate::rtsp::take_keyframe_request()
            && let Some(v) = self.video.upgrade()
        {
            v.encoder.request_keyframe();
        }
        crate::rtsp::own_video(&packet.data, packet.pts - self.base_ns);
    }
    fn audio(&self, track: usize, packet: &Arc<Pkt>) {
        if track == 0 {
            crate::rtsp::own_audio(&packet.data, packet.pts - self.base_ns);
        }
    }
}

/// Feeds the RTSP server from `canvas`: an H.264 encoder of the canvas already running without
/// B-frames at the canvas's rate when there is one (a recording's or a destination's, not one
/// whose bitrate follows its connection), else one of its own (6 Mbit/s CBR, a keyframe every
/// second); the Program's AAC encoder likewise.
pub fn start_rtsp(canvas: Id) -> Result<(), String> {
    with(|st| {
        if st.rtsp.is_some() {
            return Ok(());
        }
        let shared = st
            .videos
            .iter()
            .find(|p| {
                *p.canvas.lock() == canvas
                    && p.key.codec == VideoCodec::H264
                    && !p.key.reorder
                    && p.key.divisor == 1
                    && p.key.owner == 0
            })
            .cloned();
        let video = match shared {
            Some(v) => v,
            None => {
                let enc = EncoderConfig {
                    video_encoder: "h264".into(),
                    video_bitrate_kbps: 6000,
                    audio_encoder: "aac".into(),
                    audio_bitrate_kbps: 160,
                    constant_bitrate: true,
                    bframes: false,
                    keyint_sec: 1,
                    scaled: None,
                    audio_mix: 0,
                    adaptive: false,
                    fps_divisor: 1,
                    ten_bit: false,
                    advanced: Default::default(),
                    keyint_ms: None,
                    prores: Default::default(),
                    alpha: false,
                };
                st.video_pipe(canvas, &enc, false, false, Carry::Stream)?
            }
        };
        let shared = st.audios.iter().find(|a| a.key.mix == 0 && a.key.codec == AudioCodec::Aac).cloned();
        let audio = match shared {
            Some(a) => a,
            None => match st.audio_pipe(0, AudioCodec::Aac, 160) {
                Ok(a) => a,
                Err(e) => {
                    st.release_video(&video, 0);
                    return Err(e);
                }
            },
        };
        crate::rtsp::own_audio_config(&audio.format.config, audio.format.sample_rate, audio.format.channels);
        let sink: Arc<dyn Sink> =
            Arc::new(RtspSink { base_ns: now_ns(), format: Mutex::new(None), video: Arc::downgrade(&video) });
        let sub = video.subscribe(sink.clone());
        audio.subscribe(0, sink, sub);
        tracing::info!(%canvas, kbps = video.key.kbps, "own outputs: RTSP fed by Lightair's encoders");
        st.rtsp = Some(RtspOut { video, audio, sub });
        Ok(())
    })
}

/// Stops feeding the RTSP server.
pub fn stop_rtsp() {
    with(|st| {
        if let Some(r) = st.rtsp.take() {
            st.release_video(&r.video, r.sub);
            st.release_audio(&r.audio, r.sub);
        }
    });
}

/// Engine shutdown: every output stops, recordings finish their files first.
pub fn shutdown() {
    remove_all_taps();
    let Some(mut st) = STATE.lock().take() else { return };
    for g in st.guests.iter_mut().filter_map(Option::take).collect::<Vec<_>>() {
        st.release_video(&g.video, g.sub);
    }
    if st.camera.take().is_some() {
        runtime().update(OutputKey::VirtualCamera, |s| s.state = OutputState::Idle);
    }
    if let Some(r) = st.rtsp.take() {
        st.release_video(&r.video, r.sub);
        st.release_audio(&r.audio, r.sub);
    }
    let ids: Vec<Id> = st.clips.keys().copied().collect();
    for id in ids {
        st.stop_clips(id);
    }
    let ids: Vec<Id> = st.streams.keys().copied().collect();
    for id in ids {
        st.stop_stream(id, true);
    }
    let ids: Vec<Id> = st.recordings.keys().copied().collect();
    for id in ids {
        st.stop_recording(id);
    }
    for (_, mut r) in st.recordings.drain() {
        if let Some(t) = r.thread.take() {
            let _ = t.join();
        }
    }
    for (_, mut s) in st.streams.drain() {
        if let Some(t) = s.watch.take() {
            let _ = t.join();
        }
    }
    for p in std::mem::take(&mut st.videos) {
        remove_from_feed(&(p as Arc<dyn Consumer>));
    }
    for a in std::mem::take(&mut st.audios) {
        a.close();
    }
}

// ---------------------------------------------------------------- macOS: pictures

/// macOS: the compositor's frames copied (and scaled) by VideoToolbox's pixel transfer into the
/// encoders' own buffer pools and the taps' pools.
#[cfg(target_os = "macos")]
mod pictures {
    use std::ptr::NonNull;

    use lightair_encode::apple::{VideoEncoder, VideoSettings, VideoSink};
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::{CVPixelBuffer, CVPixelBufferPool};
    use objc2_video_toolbox::VTPixelTransferSession;

    use super::Buffer;

    /// What a tap does with each picture (its own BGRA copy of the frame, and its time), on the
    /// tap's own thread.
    pub type TapFn = Box<dyn FnMut(&CVPixelBuffer, i64) + Send>;

    /// The pictures a tap takes: BGRA.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TapFormat {
        Bgra,
    }

    /// Every encoder id is VideoToolbox's here.
    pub fn maker_of(_encoder: &str) -> u32 {
        0
    }

    /// A VideoToolbox encoder (its rate control follows the settings: `constant_bitrate`, else the
    /// average under the ceiling).
    pub fn open_encoder(
        settings: VideoSettings,
        _cbr: bool,
        _maker: u32,
        sink: VideoSink,
    ) -> Result<VideoEncoder, lightair_encode::Error> {
        VideoEncoder::new(settings, sink)
    }

    /// What became of a frame given to an encoder.
    pub enum Fed {
        /// It couldn't be copied.
        NotCopied,
        /// No picture yet (nothing to repeat).
        NoPicture,
        Encoded(Result<(), lightair_encode::Error>),
    }

    fn transfer_session() -> Option<CFRetained<VTPixelTransferSession>> {
        let mut out: *mut VTPixelTransferSession = std::ptr::null_mut();
        let status = unsafe { VTPixelTransferSession::create(None, NonNull::from(&mut out)) };
        if status != 0 {
            tracing::error!(status, "own outputs: no pixel transfer session");
            return None;
        }
        NonNull::new(out).map(|p| unsafe { CFRetained::from_raw(p) })
    }

    /// The pixel transfer session that copies (and scales) the compositor's frames into the
    /// encoder's buffers, and the last buffer encoded (repeated while no new frame comes).
    pub struct Copier {
        session: Option<CFRetained<VTPixelTransferSession>>,
        last: Option<Buffer>,
    }

    // SAFETY: used under its mutex only; the session and buffers are thread-safe CF objects.
    unsafe impl Send for Copier {}

    impl Drop for Copier {
        fn drop(&mut self) {
            if let Some(s) = &self.session {
                unsafe { s.invalidate() };
            }
        }
    }

    /// The colour the compositor's frames are in: sRGB-encoded, BT.709's primaries (attached to
    /// a frame before a conversion that changes primaries, so the transfer knows what it reads).
    fn tag_source(src: &CVPixelBuffer) {
        // (an HDR canvas's float frame says its own: PQ or HLG, BT.2020's primaries)
        if objc2_core_video::CVPixelBufferGetPixelFormatType(src) == objc2_core_video::kCVPixelFormatType_64RGBAHalf {
            return;
        }
        use objc2_core_video::{
            CVAttachmentMode, kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferColorPrimariesKey,
            kCVImageBufferTransferFunction_sRGB, kCVImageBufferTransferFunctionKey,
        };
        // SAFETY: CoreVideo's constant keys and values, attached to a live buffer.
        unsafe {
            src.set_attachment(
                kCVImageBufferColorPrimariesKey,
                kCVImageBufferColorPrimaries_ITU_R_709_2.as_ref(),
                CVAttachmentMode::ShouldPropagate,
            );
            src.set_attachment(
                kCVImageBufferTransferFunctionKey,
                kCVImageBufferTransferFunction_sRGB.as_ref(),
                CVAttachmentMode::ShouldPropagate,
            );
        }
    }

    /// Sets what `session` converts to: `color`'s matrix, and its primaries and transfer when its
    /// primaries aren't BT.709's (the only change of primaries an output makes).
    fn destination_colour(session: &VTPixelTransferSession, color: &lightair_encode::Color) {
        use objc2_video_toolbox::{
            VTSessionSetProperty, kVTPixelTransferPropertyKey_DestinationColorPrimaries,
            kVTPixelTransferPropertyKey_DestinationTransferFunction,
            kVTPixelTransferPropertyKey_DestinationYCbCrMatrix,
        };
        let (primaries, transfer, matrix) = lightair_encode::apple::color_keys(color);
        // SAFETY: VideoToolbox's constant keys and CoreVideo's constant values, read only.
        unsafe {
            VTSessionSetProperty(session, kVTPixelTransferPropertyKey_DestinationYCbCrMatrix, Some(matrix));
            if color.primaries != 1 {
                VTSessionSetProperty(session, kVTPixelTransferPropertyKey_DestinationColorPrimaries, Some(primaries));
                VTSessionSetProperty(session, kVTPixelTransferPropertyKey_DestinationTransferFunction, Some(transfer));
            }
        }
    }

    /// Whether `src` is already what `encoder` takes: its size, BGRA, IOSurface-backed.
    fn takes_as_is(encoder: &VideoEncoder, src: &CVPixelBuffer) -> bool {
        use objc2_core_video::{
            CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
            kCVPixelFormatType_32BGRA,
        };
        let s = encoder.settings();
        matches!(s.input, lightair_encode::apple::InputFormat::Bgra)
            && (CVPixelBufferGetWidth(src), CVPixelBufferGetHeight(src)) == (s.width as usize, s.height as usize)
            && CVPixelBufferGetPixelFormatType(src) == kCVPixelFormatType_32BGRA
            && CVPixelBufferGetIOSurface(Some(src)).is_some()
    }

    impl Copier {
        /// `fast`: scaled down by picking pixels, not averaging them (the plan's point scaler).
        /// `color`: what the encoder's Y'CbCr buffers are converted to (its matrix, and its
        /// primaries and transfer when they aren't the compositor's), when it takes Y'CbCr.
        pub fn new(fast: bool, color: &lightair_encode::Color) -> Copier {
            let session = transfer_session();
            if let Some(s) = &session {
                destination_colour(s, color);
            }
            if fast && let Some(s) = &session {
                use objc2_video_toolbox::{
                    VTSessionSetProperty, kVTDownsamplingMode_Decimate, kVTPixelTransferPropertyKey_DownsamplingMode,
                };
                // SAFETY: VideoToolbox's constant key and value, read only.
                unsafe {
                    VTSessionSetProperty(
                        s,
                        kVTPixelTransferPropertyKey_DownsamplingMode,
                        Some(kVTDownsamplingMode_Decimate),
                    );
                }
            }
            Copier { session, last: None }
        }

        /// Copies `frame` into a buffer of `encoder`'s and encodes it (`None`: the last again).
        pub fn feed(&mut self, encoder: &VideoEncoder, frame: Option<&Buffer>, pts: i64, key: bool) -> Fed {
            if let Some(src) = frame {
                // the compositor's frame as it is when it's already what the encoder takes (its
                // size, BGRA): no copy; the compositor doesn't draw into it while it's held
                if takes_as_is(encoder, src) {
                    self.last = Some(src.clone());
                } else {
                    match self.copy(encoder, src) {
                        Some(dst) => self.last = Some(dst),
                        None => return Fed::NotCopied,
                    }
                }
            }
            let Some(buffer) = self.last.as_ref() else { return Fed::NoPicture };
            Fed::Encoded(encoder.encode(buffer, pts, key))
        }

        /// `src` copied into a buffer from the encoder's pool, at the encoder's size.
        fn copy(&self, encoder: &VideoEncoder, src: &CVPixelBuffer) -> Option<Buffer> {
            let session = self.session.as_ref()?;
            let pool = encoder.pixel_buffer_pool()?;
            let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
            let status = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut out)) };
            if status != 0 {
                return None;
            }
            let dst = unsafe { CFRetained::from_raw(NonNull::new(out)?) };
            if encoder.settings().color.primaries != 1 {
                tag_source(src);
            }
            let status = unsafe { session.transfer_image(src, &dst) };
            (status == 0).then_some(dst)
        }
    }

    /// A pool of BGRA, IOSurface-backed buffers of one size.
    fn bgra_pool(width: u32, height: u32) -> Option<CFRetained<CVPixelBufferPool>> {
        use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFString, CFType};
        use objc2_core_video::{
            kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
            kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
        };
        let empty: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(&[], &[]);
        let (format, w, h) = (
            CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32),
            CFNumber::new_i32(width as i32),
            CFNumber::new_i32(height as i32),
        );
        // SAFETY: CoreVideo's constant keys, read only.
        let keys: [&CFString; 5] = unsafe {
            [
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferWidthKey,
                kCVPixelBufferHeightKey,
                kCVPixelBufferIOSurfacePropertiesKey,
                kCVPixelBufferMetalCompatibilityKey,
            ]
        };
        let values: [&CFType; 5] =
            [format.as_ref(), w.as_ref(), h.as_ref(), empty.as_ref(), CFBoolean::new(true).as_ref()];
        let attrs = CFDictionary::from_slices(&keys, &values);
        let mut out: *mut CVPixelBufferPool = std::ptr::null_mut();
        let status = unsafe { CVPixelBufferPool::create(None, None, Some(attrs.as_opaque()), NonNull::from(&mut out)) };
        if status != 0 {
            tracing::error!(status, width, height, "own outputs: no buffer pool");
            return None;
        }
        NonNull::new(out).map(|p| unsafe { CFRetained::from_raw(p) })
    }

    /// The session that copies (and scales) the compositor's frames into a tap's pool.
    pub struct TapCopier {
        session: CFRetained<VTPixelTransferSession>,
        pool: CFRetained<CVPixelBufferPool>,
    }

    // SAFETY: used under its tap's mutex only; the session and pool are thread-safe CF objects.
    unsafe impl Send for TapCopier {}

    impl Drop for TapCopier {
        fn drop(&mut self) {
            unsafe { self.session.invalidate() };
        }
    }

    impl TapCopier {
        pub fn new(width: u32, height: u32, _format: TapFormat) -> Result<TapCopier, String> {
            let pool = bgra_pool(width, height).ok_or_else(|| "Couldn't make pictures to send.".to_string())?;
            let session = transfer_session().ok_or_else(|| "Couldn't copy the canvas's pictures.".to_string())?;
            Ok(TapCopier { session, pool })
        }

        /// `src` copied into a buffer from the tap's pool; `None` when it couldn't be.
        pub fn copy(&mut self, src: &Buffer) -> Option<TapPicture> {
            let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
            let made = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut out)) };
            let dst = NonNull::new(out).filter(|_| made == 0).map(|p| unsafe { CFRetained::from_raw(p) })?;
            if unsafe { self.session.transfer_image(src, &dst) } != 0 {
                return None;
            }
            Some(TapPicture(dst))
        }
    }

    /// A tap's copy of a frame, on its way to the tap's thread.
    #[derive(Clone)]
    pub struct TapPicture(Buffer);

    // SAFETY: CoreVideo's buffers are reference counted thread-safely, and a tap's copy isn't
    // written once it's made.
    unsafe impl Send for TapPicture {}

    impl TapPicture {
        /// Gives the picture to the tap's function. The tap's thread.
        pub fn give(&self, f: &mut TapFn, pts: i64) {
            f(&self.0, pts);
        }

        /// The picture as a software encoder takes it (BGRA in memory), given to `f`; `None`
        /// when it couldn't be read.
        pub fn frame<R>(&self, f: impl FnOnce(lightair_encode::software::vp9::Frame<'_>) -> R) -> Option<R> {
            use objc2_core_video::{
                CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
                CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
            };
            let buffer = &*self.0;
            let flags = CVPixelBufferLockFlags::ReadOnly;
            if unsafe { CVPixelBufferLockBaseAddress(buffer, flags) } != 0 {
                return None;
            }
            let base = CVPixelBufferGetBaseAddress(buffer);
            let (stride, rows) = (CVPixelBufferGetBytesPerRow(buffer), CVPixelBufferGetHeight(buffer));
            let out = (!base.is_null()).then(|| {
                // SAFETY: a locked BGRA buffer is `rows` rows of `stride` bytes, readable until
                // it's unlocked below.
                let data = unsafe { std::slice::from_raw_parts(base as *const u8, stride * rows) };
                f(lightair_encode::software::vp9::Frame::Bgra { data, stride })
            });
            unsafe { CVPixelBufferUnlockBaseAddress(buffer, flags) };
            out
        }
    }
}

#[cfg(test)]
mod tests;
