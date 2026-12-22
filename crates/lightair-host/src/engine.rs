//! The engine: a thread of its own owning the document host and the outputs ([`EngineState`]),
//! which the app hands work to ([`Engine::post`], [`Engine::call`]).
//!
//! Nothing here draws: Lightair's own compositor draws each canvas from what the host publishes
//! (`crate::show`), the mixer plays the sound (`crate::audio_host`), and Lightair's own encoders
//! make the recordings and streams (`crate::own_outputs`).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, Sender, bounded, unbounded};

/// How the engine is started (the canvases, their sizes and rates come from the document).
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// The mixer's sample rate.
    pub sample_rate: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self { sample_rate: 48_000 }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("the engine thread didn't start: {0}")]
    Thread(String),
    #[error("the engine thread stopped")]
    Stopped,
}

/// What this engine can make: the encoder ids Lightair's own encoders answer to
/// (`crate::own_outputs`).
#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    pub encoders: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub active_fps: f64,
    pub average_frame_time_ms: f64,
    pub total_frames: u32,
    pub lagged_frames: u32,
}

pub use crate::studio_take::StudioTake;

/// State owned by the engine thread. Jobs receive `&mut EngineState`.
#[derive(Default)]
pub struct EngineState {
    /// The document as it runs: the mixer and each source's runtime.
    pub reconciler: crate::host::Host,
    /// Running recordings, streams, replay buffers and the virtual camera.
    pub outputs: crate::outputs_host::Outputs,
    /// A Studio take's per-source recordings, until they've stopped (never made yet).
    pub studio_take: Option<StudioTake>,
}

/// A piece of work for the engine thread, and where it was asked for (named when it's slow).
type Job = (Box<dyn FnOnce(&mut EngineState) + Send>, &'static std::panic::Location<'static>);

/// A job (or a wait for one) longer than this is logged with where it came from: the UI waits
/// on the engine's jobs, so a slow one is a frozen window.
const SLOW_MS: u128 = 60;

/// How often the host's runtimes are looked after (timers, web pages, switches ending) when no
/// job comes.
const TICK: Duration = Duration::from_millis(100);

/// Set once the engine thread has ended other than by [`Engine`] being dropped (a job panicked).
static STOPPED: AtomicBool = AtomicBool::new(false);

/// Whether the engine thread has stopped while the app still runs: nothing reaches the outputs or
/// the mixer any more, and [`Engine::call`] answers from an empty stand-in. Any thread.
pub fn stopped() -> bool {
    STOPPED.load(Ordering::Relaxed)
}

/// Said once, whichever noticed first: the engine thread unwinding, or a call finding it gone.
fn mark_stopped() {
    if !STOPPED.swap(true, Ordering::Relaxed) {
        tracing::error!("the engine thread stopped: nothing is shown, heard, recorded or streamed until a restart");
    }
}

/// On the engine thread: marks the engine stopped if the thread ends by a panic.
struct StopGuard;

impl Drop for StopGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            mark_stopped();
        }
    }
}

thread_local! {
    /// After the engine thread has stopped, calls run on this instead (per calling thread): an
    /// empty host with no outputs, so they get "nothing there" answers rather than a panic.
    static STAND_IN: RefCell<Option<EngineState>> = const { RefCell::new(None) };
}

/// The engine thread. Dropping it stops the outputs and the host on that thread.
pub struct Engine {
    tx: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    pub capabilities: Capabilities,
    pub version: String,
}

impl Engine {
    /// Starts the engine thread and waits until it is ready.
    pub fn start(config: EngineConfig) -> Result<Self, EngineError> {
        // Lightair's own compositor, mixer and outputs are all there is
        crate::show::set_own();
        crate::plugins::set_sample_rate(config.sample_rate);
        // the stream mix's loudness, for the meters
        crate::loudness::attach(config.sample_rate, 2);
        let (tx, rx) = unbounded::<Job>();
        let (ready_tx, ready_rx) = bounded::<()>(1);
        let rate = config.sample_rate;
        let thread = std::thread::Builder::new()
            .name("lightair-engine".into())
            .spawn(move || {
                let _guard = StopGuard;
                let mut state = EngineState { reconciler: crate::host::Host::new(rate), ..Default::default() };
                let _ = ready_tx.send(());
                let mut ticked = Instant::now();
                loop {
                    match rx.recv_timeout(TICK) {
                        Ok((job, at)) => {
                            let t = Instant::now();
                            job(&mut state);
                            let ms = t.elapsed().as_millis();
                            if ms >= SLOW_MS {
                                tracing::warn!(ms, at = %at, "slow engine job");
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    state.reconciler.follow_sight();
                    if ticked.elapsed() >= TICK {
                        ticked = Instant::now();
                        state.reconciler.tick();
                    }
                }
                shutdown(state);
            })
            .map_err(|e| EngineError::Thread(e.to_string()))?;
        ready_rx.recv().map_err(|_| EngineError::Stopped)?;
        let capabilities = Capabilities { encoders: encoders() };
        let version = env!("CARGO_PKG_VERSION").to_string();
        tracing::info!(
            version,
            encoders = capabilities.encoders.len(),
            sample_rate = config.sample_rate,
            "engine ready"
        );
        Ok(Self { tx: Some(tx), thread: Some(thread), capabilities, version })
    }

    /// Runs `f` on the engine thread without waiting.
    #[track_caller]
    pub fn post(&self, f: impl FnOnce(&mut EngineState) + Send + 'static) {
        if let Some(tx) = &self.tx {
            let _ = tx.send((Box::new(f), std::panic::Location::caller()));
        }
    }

    /// Runs `f` on the engine thread and returns its result (the caller waits: behind whatever
    /// the engine is doing first, too). Once the engine thread has stopped ([`stopped`]), `f`
    /// runs on the calling thread against an empty stand-in instead.
    #[track_caller]
    pub fn call<R: Send + 'static>(&self, f: impl FnOnce(&mut EngineState) -> R + Send + 'static) -> R {
        let at = std::panic::Location::caller();
        if stopped() {
            return stand_in(f);
        }
        let t = Instant::now();
        let (tx, rx) = bounded(1);
        // taken by the engine thread when it runs the job; still here if the job never ran
        let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(f)));
        let job = {
            let slot = slot.clone();
            move |s: &mut EngineState| {
                let f = slot.lock().ok().and_then(|mut f| f.take());
                if let Some(f) = f {
                    let _ = tx.send(f(s));
                }
            }
        };
        if let Some(q) = &self.tx {
            let _ = q.send((Box::new(job), at));
        }
        let Ok(r) = rx.recv() else {
            mark_stopped();
            let f = slot.lock().ok().and_then(|mut f| f.take());
            // the engine thread ended while this job waited (or before it was sent): the
            // stand-in answers; if the job itself was what panicked there, there's no answer
            return match f {
                Some(f) => stand_in(f),
                None => panic!("the engine stopped while running a call from {at}"),
            };
        };
        let ms = t.elapsed().as_millis();
        if ms >= SLOW_MS {
            tracing::warn!(ms, at = %at, thread = std::thread::current().name().unwrap_or("?"), "waited on the engine");
        }
        r
    }
}

/// Runs `f` on this thread's stand-in for the stopped engine.
fn stand_in<R>(f: impl FnOnce(&mut EngineState) -> R) -> R {
    STAND_IN.with(|cell| match cell.try_borrow_mut() {
        Ok(mut state) => f(state.get_or_insert_with(EngineState::default)),
        // (a call from inside a stand-in call: a fresh one)
        Err(_) => f(&mut EngineState::default()),
    })
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Stops everything on the engine thread: the outputs first (recordings finish their files),
/// then the host lets every runtime and the mixer go.
fn shutdown(state: EngineState) {
    let EngineState { mut reconciler, mut outputs, studio_take: _ } = state;
    outputs.shutdown();
    reconciler.clear();
    crate::loudness::detach();
    crate::show::clear();
    tracing::info!("engine stopped");
}

/// The encoder ids Lightair's own encoders take (macOS: VideoToolbox's H.264, HEVC and ProRes,
/// Apple's AAC, and Opus for WebRTC), by the ids the app's settings use, and the software
/// encoders (H.264 always, AV1 when this build has SVT-AV1).
fn encoders() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        use crate::outputs::{H264_ENCODERS, HEVC_ENCODERS, PRORES_ENCODERS};
        H264_ENCODERS
            .iter()
            .chain(HEVC_ENCODERS)
            .chain(PRORES_ENCODERS)
            .filter(|id| id.contains("videotoolbox"))
            .copied()
            .chain(software_encoders())
            .chain(["CoreAudio_AAC", "ffmpeg_opus"])
            .map(String::from)
            .collect()
    }
    #[cfg(windows)]
    {
        // on a thread of its own: Media Foundation joins COM's multithreaded apartment, and the
        // engine starts on the main thread, which the window's OLE needs single-threaded
        std::thread::spawn(windows_encoders).join().unwrap_or_default()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    Vec::new()
}

/// The software video encoders this build has: H.264 (the system's own encoder) and AV1 when
/// SVT-AV1 was linked.
#[cfg(any(target_os = "macos", windows))]
fn software_encoders() -> impl Iterator<Item = &'static str> {
    use crate::outputs::{SOFTWARE_AV1, SOFTWARE_H264};
    std::iter::once(SOFTWARE_H264).chain(lightair_encode::software::av1::AVAILABLE.then_some(SOFTWARE_AV1))
}

/// Windows: the GPU's encoders through their makers' own interfaces (NVENC, AMF, oneVPL: the
/// default) or through Media Foundation alone (`media_foundation`), for encoders opened from
/// now on: recordings, streams and the Editor's exports (Settings › Recording). Set before the
/// engine starts, which lists the encoders. Elsewhere nothing.
pub fn set_media_foundation_encoders(media_foundation: bool) {
    #[cfg(windows)]
    {
        use lightair_encode::windows::{EncoderApi, set_encoder_api};
        set_encoder_api(if media_foundation { EncoderApi::MediaFoundation } else { EncoderApi::VendorSdk });
    }
    #[cfg(not(windows))]
    let _ = media_foundation;
}

/// Windows: the GPU encoders found (their makers' own interfaces', then Media Foundation's), by
/// the ids the app's settings use for their maker (NVENC, Quick Sync, AMF), then AAC (Media
/// Foundation's), the software encoders, then AAC (Media Foundation's) and Opus. AV1 where the GPU
/// has an AV1 encoder (through its maker's interface only).
#[cfg(windows)]
fn windows_encoders() -> Vec<String> {
    use lightair_encode::VideoCodec;
    use lightair_encode::windows::{Vendor, hardware_encoders};
    let mut ids = Vec::new();
    for (codec, ids_by_maker) in [
        (VideoCodec::H264, ["jim_nvenc", "obs_qsv11_v2", "h264_texture_amf"]),
        (VideoCodec::Hevc { main10: false }, ["jim_hevc_nvenc", "obs_qsv11_hevc", "h265_texture_amf"]),
        (VideoCodec::Av1, ["jim_av1_nvenc", "obs_qsv11_av1", "av1_texture_amf"]),
    ] {
        let found = hardware_encoders(codec).unwrap_or_else(|e| {
            tracing::warn!(%e, codec = codec.name(), "the GPU's encoders couldn't be listed");
            Vec::new()
        });
        for (vendor, id) in [Vendor::Nvidia, Vendor::Intel, Vendor::Amd].into_iter().zip(ids_by_maker) {
            if found.iter().any(|e| e.vendor == Some(vendor)) {
                ids.push(id.to_string());
            }
        }
    }
    if ids.is_empty() {
        tracing::warn!("no GPU encoder found: recording and streaming use the software encoders");
    }
    ids.extend(software_encoders().map(String::from));
    ids.extend(["ffmpeg_aac", "ffmpeg_opus"].map(String::from));
    ids
}

/// Frame statistics: the primary canvas's compositor frames. Any thread.
pub fn read_stats() -> Stats {
    let (active_fps, average_frame_time_ms, total_frames, lagged_frames) = crate::program::frame_stats();
    Stats { active_fps, average_frame_time_ms, total_frames, lagged_frames }
}
