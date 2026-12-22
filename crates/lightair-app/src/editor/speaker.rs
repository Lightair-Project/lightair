//! The Editor player's sound (and the take player's): the sequence's mix (`mix::Mix`, the same
//! one the export renders) pulled from the playhead on a thread and played on the monitor
//! output; and how far it has played (the picture follows it).
//!
//! One output stream stays open while the Editor plays and scrubs (paused a few seconds after
//! the last sound). Playing from anywhere only changes where the mix is read: the mix is kept
//! while the sequence doesn't change, its sources' sound already read, so play and seek start
//! within a buffer of the output. Nothing is started per play or per seek.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use lightair_render::mix::{Mix, Recipe};
use lightair_render::sequence::SeqRef;
use lightair_render::sound::resample::{Quality, Resample};

/// The mix's rate (the output's may differ: changed on the way, quickly).
const RATE: u32 = lightair_render::sound::RATE;
/// Mix frames made at a time (about 21 ms).
const BLOCK: usize = 1024;

/// One play (or one scrubbing moment): where the output stands in it.
struct Session {
    /// Output frames heard.
    frames: AtomicU64,
    /// Silent until the picture is ready.
    go: AtomicBool,
    stop: AtomicBool,
    /// A snippet's length (output frames), and its fades in and out.
    limit: Option<u64>,
    fades: (u64, u64),
    /// The engine's count of sessions alive.
    alive: Arc<AtomicUsize>,
}

/// Sound playing. Dropped: it stops.
pub struct Speaker {
    session: Arc<Session>,
    clock: Clock,
}

/// How much of the sound has been heard (shared with the picture's thread).
#[derive(Clone)]
pub struct Clock {
    session: Arc<Session>,
    rate: u32,
}

impl Clock {
    /// The sound starts (with the first frame).
    pub fn start(&self) {
        self.session.go.store(true, Ordering::Relaxed);
    }

    /// Heard so far, in ms; `None` before the first sound.
    pub fn heard_ms(&self) -> Option<u64> {
        let f = self.session.frames.load(Ordering::Relaxed);
        (f > 0).then(|| f * 1000 / self.rate as u64)
    }
}

/// A session's sound as the output takes it.
struct Feed {
    rx: rtrb::Consumer<f32>,
    session: Arc<Session>,
}

/// The output stream, open on its own thread.
struct Engine {
    /// The output it was opened on (its id in the preferences; empty: the system's).
    device: String,
    rate: u32,
    /// The next session, taken by the output at its next buffer.
    next: Arc<Mutex<Option<Feed>>>,
    /// Wakes the stream (paused while nothing plays).
    wake: mpsc::Sender<()>,
    alive: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

impl Engine {
    /// Opens `device` (else the system's output) on a thread of its own; `None` if there's
    /// nowhere to play.
    fn open(device: String) -> Option<Engine> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Option<u32>>(1);
        let (wake, woken) = mpsc::channel::<()>();
        let next: Arc<Mutex<Option<Feed>>> = Arc::new(Mutex::new(None));
        let alive = Arc::new(AtomicUsize::new(0));
        let broken = Arc::new(AtomicBool::new(false));
        let (taken, playing_now, failed) = (next.clone(), alive.clone(), broken.clone());
        let chosen = device.clone();
        std::thread::Builder::new()
            .name("editor-sound".into())
            .spawn(move || {
                let mut current: Option<Feed> = None;
                let mut fill = move |data: &mut [f32], channels: usize| {
                    data.fill(0.0);
                    // a new session: from its first sample
                    if let Ok(mut n) = taken.try_lock()
                        && let Some(f) = n.take()
                    {
                        current = Some(f);
                    }
                    let Some(f) = current.as_mut() else { return };
                    let s = &f.session;
                    if s.stop.load(Ordering::Relaxed) {
                        current = None;
                        return;
                    }
                    if !s.go.load(Ordering::Relaxed) {
                        return;
                    }
                    let want = data.len() / channels;
                    let have = (f.rx.slots() / 2).min(want);
                    let done = s.frames.load(Ordering::Relaxed);
                    // a snippet: its envelope, then nothing
                    let gain = |k: usize| -> f32 {
                        let Some(limit) = s.limit else { return 1.0 };
                        let i = done + k as u64;
                        if i >= limit {
                            return 0.0;
                        }
                        let up = (i as f32 / s.fades.0.max(1) as f32).min(1.0);
                        let down = ((limit - i) as f32 / s.fades.1.max(1) as f32).min(1.0);
                        up * down
                    };
                    if let Ok(chunk) = f.rx.read_chunk(have * 2) {
                        let (a, b) = chunk.as_slices();
                        let at = |i: usize| if i < a.len() { a[i] } else { b[i - a.len()] };
                        for k in 0..have {
                            let g = gain(k);
                            let (l, r) = (at(k * 2) * g, at(k * 2 + 1) * g);
                            if channels == 1 {
                                data[k] = (l + r) * 0.5;
                            } else {
                                data[k * channels] = l;
                                data[k * channels + 1] = r;
                            }
                        }
                        chunk.commit_all();
                    }
                    // (sound not made in time isn't heard: the picture waits for it)
                    s.frames.fetch_add(have as u64, Ordering::Relaxed);
                };
                if nowhere() {
                    let _ = ready_tx.send(Some(RATE));
                    drain(&woken, fill);
                    return;
                }
                let Some(dev) =
                    lightair_host::devices::find_output(&chosen).or_else(|| lightair_host::devices::find_output(""))
                else {
                    let _ = ready_tx.send(None);
                    return;
                };
                let Ok(config) = dev.default_output_config() else {
                    let _ = ready_tx.send(None);
                    return;
                };
                let (rate, channels) = (config.sample_rate(), config.channels() as usize);
                let stream = dev.build_output_stream(
                    cpal::StreamConfig {
                        channels: channels as u16,
                        sample_rate: rate,
                        buffer_size: cpal::BufferSize::Default,
                    },
                    move |data: &mut [f32], _| fill(data, channels),
                    move |e| {
                        tracing::warn!(%e, "editor sound");
                        failed.store(true, Ordering::Relaxed);
                    },
                    None,
                );
                let Ok(stream) = stream else {
                    let _ = ready_tx.send(None);
                    return;
                };
                if stream.play().is_err() {
                    let _ = ready_tx.send(None);
                    return;
                }
                let _ = ready_tx.send(Some(rate));
                // paused a few seconds after the last session, played again when one starts
                let mut running = true;
                loop {
                    match woken.recv_timeout(Duration::from_secs(3)) {
                        Ok(()) if !running => running = stream.play().is_ok(),
                        Ok(()) => {}
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if running && playing_now.load(Ordering::Relaxed) == 0 {
                                running = stream.pause().is_err();
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .ok()?;
        let rate = ready_rx.recv_timeout(Duration::from_secs(3)).ok().flatten()?;
        Some(Engine { device, rate, next, wake, alive, broken })
    }
}

/// For checks (`LIGHTAIR_SOUND_NOWHERE=1`): no output is opened; the sound goes by at its own pace and its
/// level is told in the log.
fn nowhere() -> bool {
    crate::secrets::hook_var("LIGHTAIR_SOUND_NOWHERE").is_some_and(|v| v == "1")
}

/// Takes the sound `fill` gives as an output would, until the engine goes (`woken`).
fn drain(woken: &mpsc::Receiver<()>, mut fill: impl FnMut(&mut [f32], usize)) {
    let mut data = vec![0.0f32; RATE as usize / 100 * 2];
    let (began, mut peak) = (std::time::Instant::now(), 0.0f32);
    for n in 1u64.. {
        if let Err(mpsc::TryRecvError::Disconnected) = woken.try_recv() {
            return;
        }
        fill(&mut data, 2);
        peak = data.iter().fold(peak, |p, v| p.max(v.abs()));
        if n.is_multiple_of(50) && peak > 0.0 {
            tracing::info!(db = 20.0 * f64::from(peak).log10(), "CHECK editor sound");
            peak = 0.0;
        }
        std::thread::sleep(Duration::from_millis(n * 10).saturating_sub(began.elapsed()));
    }
}

/// The headphones chosen in Settings (their id; empty: the system's output), read from the
/// preferences file.
fn headphones() -> String {
    crate::prefs::load_from(&crate::prefs::path()).headphones_device.map(|(_, id)| id).unwrap_or_default()
}

static HEADPHONES: crate::slow::Slow<String> =
    crate::slow::Slow::new(Duration::from_secs(2), |_| headphones());

impl Speaker {
    /// The sequence's sound from `from_ms` on the monitor (the output the Live mixer's monitor
    /// uses, in the preferences; else the default one); `None` if it has none, or there's
    /// nowhere to play it.
    pub fn start(seq: SeqRef<'_>, from_ms: u64) -> Option<Speaker> {
        Self::open(seq, from_ms, None)
    }

    /// A moment of the sound from `from_ms`, `ms` long, faded in and out (scrubbing), then
    /// silence.
    pub fn snippet(seq: SeqRef<'_>, from_ms: u64, ms: u64) -> Option<Speaker> {
        Self::open(seq, from_ms, Some(ms))
    }

    fn open(seq: SeqRef<'_>, from_ms: u64, limit_ms: Option<u64>) -> Option<Speaker> {
        let recipe = Recipe::of(seq, RATE)?;
        // the headphones chosen in Settings (by their id), else the system's output: read afresh
        // to play; a scrub's snippets (many a second) keep the output that's open, and take the
        // choice as last read only when none is
        let mut engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        let broken = engine.as_ref().is_none_or(|e| e.broken.load(Ordering::Relaxed));
        let chosen = match limit_ms {
            Some(_) if !broken => None,
            Some(_) => Some(HEADPHONES.get()),
            None => {
                HEADPHONES.forget();
                Some(headphones())
            }
        };
        if let Some(chosen) = chosen
            && (broken || engine.as_ref().is_some_and(|e| e.device != chosen))
        {
            *engine = None;
            *engine = Some(Engine::open(chosen)?);
        }
        let e = engine.as_ref()?;
        let rate = e.rate;
        let session = Arc::new(Session {
            frames: AtomicU64::new(0),
            go: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            limit: limit_ms.map(|ms| ms * rate as u64 / 1000),
            fades: ((rate / 400) as u64, (rate / 60) as u64),
            alive: e.alive.clone(),
        });
        e.alive.fetch_add(1, Ordering::Relaxed);
        // a second of sound made ahead
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(rate as usize * 2);
        *e.next.lock().unwrap_or_else(|e| e.into_inner()) = Some(Feed { rx, session: session.clone() });
        let _ = e.wake.send(());
        drop(engine);
        let feeding = session.clone();
        std::thread::Builder::new()
            .name("editor-sound-mix".into())
            .spawn(move || feed(recipe, from_ms, rate, tx, &feeding))
            .ok()?;
        Some(Speaker { clock: Clock { session: session.clone(), rate }, session })
    }

    pub fn clock(&self) -> Clock {
        self.clock.clone()
    }
}

/// The mix from `from_ms` into the output's ring at its `rate`, waiting while it's full, until
/// the session stops (or, a snippet, has made its length). Past the sequence's end: silence,
/// time still going by.
fn feed(recipe: Recipe, from_ms: u64, rate: u32, mut tx: rtrb::Producer<f32>, s: &Session) {
    let mix = match Mix::shared(recipe) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(%e, "editor sound");
            return;
        }
    };
    let mut at = from_ms * RATE as u64 / 1000;
    let mut resample = (rate != RATE).then(|| Resample::new(RATE, rate, 2, Quality::Fast));
    let mut out: Vec<f32> = Vec::with_capacity(BLOCK * 4);
    let mut made = 0u64;
    while !s.stop.load(Ordering::Relaxed) {
        if s.limit.is_some_and(|l| made >= l) {
            return;
        }
        let block = mix.render_at(at, BLOCK);
        at += BLOCK as u64;
        out.clear();
        match &mut resample {
            Some(r) => r.push(&block, &mut out),
            None => out.extend_from_slice(&block),
        }
        let mut i = 0;
        while i < out.len() {
            if s.stop.load(Ordering::Relaxed) {
                return;
            }
            let room = tx.slots() / 2 * 2;
            if room == 0 {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            for v in &out[i..(i + room).min(out.len())] {
                let _ = tx.push(*v);
            }
            i = (i + room).min(out.len());
        }
        made += (out.len() / 2) as u64;
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.session.stop.store(true, Ordering::Relaxed);
        self.session.alive.fetch_sub(1, Ordering::Relaxed);
    }
}
