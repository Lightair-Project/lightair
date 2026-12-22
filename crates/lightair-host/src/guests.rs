//! Remote guests in the desktop (`lightair-guests`, docs/plans/remote-guests.md): the one guest
//! server, each Guest source's runtime and the sound each guest hears back.
//!
//! - **The server** ([`service`]) is made on first use and listens only while a link exists
//!   (the app makes and stops links). Its certificate is kept in Lightair's data folder.
//! - **A guest's picture** arrives as H.264 and is decoded the moment it comes, as a phone
//!   camera's (`phone_decode`: VideoToolbox on macOS, Media Foundation on Windows), or as VP8
//!   decoded by `lightair-guests` and copied into a buffer of the compositor's; each picture
//!   is published as the source's newest ([`crate::frames`]), so the compositor draws it like any
//!   runtime's. The last picture stays while the guest reconnects; when they leave their source
//!   shows nothing until they're back, and their decoder is let go.
//! - **A guest's sound** goes into the mixer by the source's id (a track takes it like any other
//!   source).
//! - **What a guest hears** ([`Hears`]): the program without their own sound (a mix-minus the
//!   audio engine makes per guest), the program itself, or nothing, resampled to 48 kHz and sent
//!   to each admitted, connected guest the moment each block is mixed.
//! - **What a guest sees** (`watch`): the program as video in two versions, Normal and
//!   Small, each encoded once by an encoder of its own (`own_outputs`: H.264, at most 30 frames a
//!   second, at its own rate) and only while a guest takes it; each guest gets the one their
//!   link carries (`lightair-guests`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// The guests crate itself, for the app's views (presets, stats, uploads, the relay, storage and
/// the Keychain's secret store).
pub use lightair_guests as api;
use lightair_guests::{Config, Guests, Sink};
pub use lightair_guests::{Phase, Status};
use lightair_model::Id;
use parking_lot::Mutex;

/// The workspace kind of a Guest source.
pub const KIND: &str = lightair_model::kinds::GUEST;

/// What a guest hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Hears {
    /// The show without their own sound (a mix-minus).
    #[default]
    Everyone,
    /// The program mix as it goes out.
    Program,
    Silence,
}

impl Hears {
    pub fn from_settings(s: &serde_json::Value) -> Hears {
        match s["hears"].as_str() {
            Some("program") => Hears::Program,
            Some("silence") => Hears::Silence,
            _ => Hears::Everyone,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Hears::Everyone => "everyone",
            Hears::Program => "program",
            Hears::Silence => "silence",
        }
    }
}

/// The invite settings a Guest source's settings say.
pub fn invite_settings(name: &str, s: &serde_json::Value) -> lightair_guests::InviteSettings {
    lightair_guests::InviteSettings {
        label: name.to_string(),
        camera: lightair_guests::Camera::from_label(s["camera"].as_str().unwrap_or("720p")),
        microphone: lightair_guests::Microphone::from_label(s["microphone"].as_str().unwrap_or("voice")),
        preset: lightair_guests::Preset::from_label(s["preset"].as_str().unwrap_or("podcast")),
        hide_address: s["hide_address"].as_bool().unwrap_or(false),
        reusable: s["reusable"].as_bool().unwrap_or(false),
    }
}

/// A new Guest source's settings.
pub fn default_settings() -> serde_json::Value {
    serde_json::json!({"camera": "720p", "microphone": "voice", "hears": "everyone"})
}

/// Each guest source's way in: its pictures to decode, what it hears.
struct Route {
    units: crossbeam_channel::Sender<(Vec<u8>, u64)>,
    hears: Hears,
    /// The decoded picture's height, once there is one.
    height: u32,
    /// On the call (live or reconnecting): their sound back is taken; and whether a picture of
    /// theirs is shown.
    on_call: bool,
    showing: bool,
}

#[derive(Default)]
struct Router {
    routes: Mutex<HashMap<String, Route>>,
}

/// A source's id from its key (its id as text).
pub fn id_of(key: &str) -> Option<Id> {
    serde_json::from_value(serde_json::Value::String(key.to_string())).ok()
}

/// Counts changes to any guest's state (the app redraws when it moves).
static GENERATION: AtomicU64 = AtomicU64::new(0);

impl Sink for Router {
    fn video(&self, key: &str, annex_b: &[u8], pts_90k: u64) {
        if let Some(r) = self.routes.lock().get(key) {
            let _ = r.units.try_send((annex_b.to_vec(), pts_90k));
        }
    }

    fn audio(&self, key: &str, samples: &[f32], channels: u32, rate: u32) {
        let Some(id) = id_of(key) else { return };
        let channels = channels.max(1) as usize;
        let frames = samples.len() / channels;
        let mut planes = vec![Vec::with_capacity(frames); channels.min(2)];
        for f in samples.chunks_exact(channels) {
            for (c, p) in planes.iter_mut().enumerate() {
                p.push(f[c]);
            }
        }
        let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
        crate::bridge::sound(id, &refs, rate);
    }

    /// Sound with the moment it's to be played: the mixer holds it to that moment (plus the
    /// latency every stamped source has), lined up with the picture `lightair-guests` hands over
    /// then.
    fn audio_at(&self, key: &str, samples: &[f32], channels: u32, rate: u32, at: Option<std::time::Instant>) {
        let Some(at) = at else { return self.audio(key, samples, channels, rate) };
        let Some(slot) = id_of(key).and_then(crate::audio_host::slot_of) else { return };
        // the moment on Lightair's clock (the pictures' too)
        let now = std::time::Instant::now();
        let ahead = if at >= now { (at - now).as_nanos() as i64 } else { -((now - at).as_nanos() as i64) };
        slot.push_at(samples, channels, rate, crate::clock::now_ns() as i64 + ahead);
    }

    fn changed(&self, _key: &str) {
        GENERATION.fetch_add(1, Ordering::Relaxed);
        // a guest came or went: their sound back and picture, the program's encoders for them
        watch::nudge();
    }

    fn network(&self) {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }

    /// A VP8 guest's picture, decoded by `lightair-guests`: published like an H.264 guest's.
    fn picture(&self, key: &str, picture: &lightair_guests::Picture, _pts_90k: u64) {
        let Some(id) = id_of(key) else { return };
        if !self.routes.lock().contains_key(key) {
            return;
        }
        #[cfg(any(target_os = "macos", windows))]
        if let Some(buffer) = vp8_buffer(picture) {
            set_height(key, picture.height);
            crate::frames::publish(id, buffer);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = (id, picture);
    }
}

/// A VP8 guest's picture in a buffer of the compositor's (BGRA).
#[cfg(target_os = "macos")]
fn vp8_buffer(picture: &lightair_guests::Picture) -> Option<crate::buffers::Buffer> {
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    let buffer = crate::buffers::bgra_buffer(picture.width, picture.height)?;
    // SAFETY: the buffer is locked while its bytes are written, within its data size
    unsafe { CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0)) };
    let stride = CVPixelBufferGetBytesPerRow(&buffer);
    let base = CVPixelBufferGetBaseAddress(&buffer) as *mut u8;
    if !base.is_null() {
        let bytes = unsafe { std::slice::from_raw_parts_mut(base, CVPixelBufferGetDataSize(&buffer)) };
        picture.write_bgra(bytes, stride);
    }
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0)) };
    (!base.is_null()).then_some(buffer)
}

#[cfg(windows)]
fn vp8_buffer(picture: &lightair_guests::Picture) -> Option<crate::buffers::Buffer> {
    let (w, h) = (picture.width, picture.height);
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    picture.write_rgba(&mut rgba, w as usize * 4);
    crate::buffers::from_rgba(&rgba, w, h)
}

fn router() -> &'static Arc<Router> {
    static ROUTER: OnceLock<Arc<Router>> = OnceLock::new();
    ROUTER.get_or_init(Default::default)
}

/// For checks: a guest who is only a moving picture and a tone, from where a real one's decoded picture
/// and sound come in; until the app quits.
#[cfg(feature = "test-hooks")]
pub fn made_up(id: Id) {
    let key = id.to_string();
    let run = move || {
        let (w, h) = (640usize, 360usize);
        let began = std::time::Instant::now();
        let (mut y, c) = (vec![0u8; w * h], vec![110u8; w * h / 4]);
        for n in 0..u64::MAX {
            // (a bar that goes across once a second, on a grey ramp)
            let bar = (n as usize % 30) * w / 30;
            for (i, p) in y.iter_mut().enumerate() {
                let x = i % w;
                *p = if (bar..bar + 24).contains(&x) { 235 } else { 60 + (x * 80 / w) as u8 };
            }
            let picture = lightair_guests::Picture {
                width: w as u32,
                height: h as u32,
                y: (&y, w),
                cb: (&c, w / 2),
                cr: (&c, w / 2),
                full_range: false,
            };
            router().picture(&key, &picture, n * 3_000);
            let tone = |i: u64| ((n * 1_600 + i) as f32 * 330.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.2;
            let sound: Vec<f32> = (0..1_600).map(tone).collect();
            router().audio(&key, &sound, 1, 48_000);
            let next = std::time::Duration::from_secs_f64((n + 1) as f64 / 30.0);
            std::thread::sleep(next.saturating_sub(began.elapsed()));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("lightair-guest-made".into()).spawn(run) {
        tracing::warn!(%e, "a made-up guest");
    }
}

/// The guest server (listening only while a link exists).
pub fn service() -> &'static Guests {
    static SERVICE: OnceLock<Guests> = OnceLock::new();
    SERVICE.get_or_init(|| {
        let config = Config {
            identity_dir: Some(lightair_platform::paths::data_dir().join("guests")),
            // the program goes back as video where Lightair's own encoders run
            return_video: cfg!(any(target_os = "macos", windows)),
            ..Config::default()
        };
        Guests::new(config, router().clone())
    })
}

/// Changes whenever any guest's state does.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The height of the pictures a guest sends now, once decoded.
pub fn picture_height(source: Id) -> Option<u32> {
    router().routes.lock().get(&source.to_string()).map(|r| r.height).filter(|h| *h > 0)
}

fn set_height(key: &str, height: u32) {
    if let Some(r) = router().routes.lock().get_mut(key)
        && r.height != height
    {
        r.height = height;
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(r) = router().routes.lock().get_mut(key) {
        r.showing = true;
    }
}

/// One Guest source's runtime: its pictures decoded on a thread of its own while it lasts.
pub struct GuestRuntime {
    id: Id,
}

impl GuestRuntime {
    pub fn new(id: Id, settings: &serde_json::Value) -> GuestRuntime {
        // its sound straight into a track of the mixer
        crate::audio_host::feed_slot(id);
        let (tx, rx) = crossbeam_channel::bounded::<(Vec<u8>, u64)>(120);
        let key = id.to_string();
        router().routes.lock().insert(
            key.clone(),
            Route { units: tx, hears: Hears::from_settings(settings), height: 0, on_call: false, showing: false },
        );
        let spawned =
            std::thread::Builder::new().name("lightair-guest-decode".into()).spawn(move || decode(id, key, rx));
        if spawned.is_err() {
            tracing::warn!(%id, "guest: couldn't start its decoder");
        }
        // nothing more until they're on the call (`watch`): no tap, no decoder
        GuestRuntime { id }
    }

    pub fn set_settings(&mut self, settings: &serde_json::Value) {
        let hears = Hears::from_settings(settings);
        let changed = router().routes.lock().get_mut(&self.id.to_string()).is_some_and(|r| {
            let changed = r.hears != hears && r.on_call;
            r.hears = hears;
            changed
        });
        if changed {
            returns::set(self.id, hears);
        }
    }
}

impl Drop for GuestRuntime {
    fn drop(&mut self) {
        // (the decoding thread ends once its channel closes)
        router().routes.lock().remove(&self.id.to_string());
        crate::audio_host::feeds_itself_no_more(self.id);
        #[cfg(any(target_os = "macos", windows))]
        crate::frames::forget(self.id);
        returns::release(self.id);
    }
}

/// Decodes a guest's pictures until their route goes.
#[cfg(any(target_os = "macos", windows))]
fn decode(id: Id, key: String, units: crossbeam_channel::Receiver<(Vec<u8>, u64)>) {
    let k = key.clone();
    #[cfg(target_os = "macos")]
    let pictures: crate::phone_decode::Pictures = Arc::new(move |image, _pts| {
        use objc2_core_foundation::Type as _;
        set_height(&k, objc2_core_video::CVPixelBufferGetHeight(image) as u32);
        crate::frames::publish(id, image.retain());
    });
    #[cfg(windows)]
    let pictures: crate::phone_decode::Pictures = Arc::new(move |image, _pts| {
        set_height(&k, image.size().1);
        crate::frames::publish(id, image.clone());
    });
    // made with their first picture, let go when they leave (an empty unit says so)
    let mut decoder: Option<crate::phone_decode::Decoder> = None;
    for (unit, pts) in units {
        if unit.is_empty() {
            decoder = None;
            continue;
        }
        decoder
            .get_or_insert_with(|| crate::phone_decode::Decoder::new(true, pictures.clone()))
            .video(false, &unit, pts, None);
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn decode(_id: Id, _key: String, units: crossbeam_channel::Receiver<(Vec<u8>, u64)>) {
    for _ in units {}
}

/// What follows guests coming and going, on a thread of its own woken by their changes (and
/// only then: nothing runs at rest):
/// - **Their sound back** ([`returns`]): a guest's mix-minus tap is taken while they're on the
///   call and let go when they're not: an invited guest who hasn't joined costs nothing.
/// - **Their picture**: when they leave (or are sent away, or their link ends), their source
///   shows nothing rather than their last picture, and their decoder is let go.
/// - **The program for guests**: each version's encoder started when the first guest takes it
///   and stopped when the last one goes (a guest moving between versions says so too).
mod watch {
    use std::time::Duration;

    use super::*;

    static NUDGE: OnceLock<crossbeam_channel::Sender<()>> = OnceLock::new();

    /// Something about a guest may have changed.
    pub(super) fn nudge() {
        let tx = NUDGE.get_or_init(|| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let spawned = std::thread::Builder::new().name("lightair-guests-watch".into()).spawn(move || run(rx));
            if spawned.is_err() {
                tracing::warn!("guests: no thread to follow them");
            }
            tx
        });
        let _ = tx.try_send(());
    }

    fn run(nudges: crossbeam_channel::Receiver<()>) {
        let mut encoders = Encoders::default();
        loop {
            // at rest: until a guest changes; a start that failed (the canvas not ready yet) is
            // tried again twice a second
            let woke = if encoders.retry {
                !matches!(
                    nudges.recv_timeout(Duration::from_millis(500)),
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected)
                )
            } else {
                nudges.recv().is_ok()
            };
            if !woke {
                return;
            }
            follow();
            encoders.follow();
        }
    }

    /// Each guest's sound back and picture as their phase says.
    fn follow() {
        let routes: Vec<(String, Hears, bool, bool)> =
            router().routes.lock().iter().map(|(k, r)| (k.clone(), r.hears, r.on_call, r.showing)).collect();
        for (key, hears, was_on, showing) in routes {
            let Some(id) = id_of(&key) else { continue };
            let phase = service().status(&key).map(|s| s.phase);
            let on = matches!(phase, Some(Phase::Live | Phase::Reconnecting));
            if on != was_on {
                if on {
                    returns::set(id, hears);
                } else {
                    returns::release(id);
                }
            }
            // gone (not on the call nor coming onto it): nothing of theirs shown
            let gone = !on && !matches!(phase, Some(Phase::Joining));
            let clear = gone && showing;
            if let Some(r) = router().routes.lock().get_mut(&key) {
                r.on_call = on;
                if clear {
                    r.showing = false;
                    r.height = 0;
                    let _ = r.units.try_send((Vec::new(), 0));
                }
            }
            if clear {
                #[cfg(any(target_os = "macos", windows))]
                crate::frames::forget(id);
                GENERATION.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    #[derive(Default)]
    struct Encoders {
        running: [bool; 2],
        retry: bool,
        said: bool,
    }

    impl Encoders {
        #[cfg(any(target_os = "macos", windows))]
        fn follow(&mut self) {
            use lightair_guests::ReturnQuality;
            self.retry = false;
            let guests = service();
            for q in ReturnQuality::ALL {
                let i = q.index();
                let wanted = guests.program_wanted(q);
                if !wanted && self.running[i] {
                    crate::own_outputs::stop_guest_return(i);
                    self.running[i] = false;
                }
                if !wanted || self.running[i] {
                    continue;
                }
                let to: crate::own_outputs::GuestPictures =
                    Arc::new(move |data, key, pts| service().send_program(q, data, key, pts));
                let keyframe: crate::own_outputs::GuestKeyframe = Arc::new(move || service().program_keyframe(q));
                let started =
                    crate::program::primary_canvas().ok_or_else(|| "there's no canvas yet".to_string()).and_then(
                        |canvas| crate::own_outputs::start_guest_return(i, canvas, q.size(), q.kbps(), to, keyframe),
                    );
                match started {
                    Ok(()) => (self.running[i], self.said) = (true, false),
                    Err(e) => {
                        if !std::mem::replace(&mut self.said, true) {
                            tracing::warn!(%e, "guests: the program can't be encoded for them yet");
                        }
                        self.retry = true;
                    }
                }
            }
        }

        #[cfg(not(any(target_os = "macos", windows)))]
        fn follow(&mut self) {}
    }
}

/// The host talking to one guest alone (Talk held): the host's microphone (mono, at
/// [`crate::audio_host::LISTEN_RATE`], taken before its fader and mute, so it reaches the guest
/// even while it's off the air) mixed into that guest's return only, never Program's.
pub fn set_talk(guest: Id, mic: Option<rtrb::Consumer<i16>>) {
    talk::set(guest, mic);
}

mod talk {
    use super::*;

    struct Talk {
        mic: rtrb::Consumer<i16>,
        /// The last sample, and where the next 48 kHz frame falls after it (in mic samples).
        last: f32,
        phase: f64,
    }

    static TALKS: Mutex<Vec<(Id, Talk)>> = Mutex::new(Vec::new());

    pub(super) fn set(guest: Id, mic: Option<rtrb::Consumer<i16>>) {
        let mut t = TALKS.lock();
        t.retain(|(g, _)| *g != guest);
        if let Some(mic) = mic {
            t.push((guest, Talk { mic, last: 0.0, phase: 0.0 }));
        }
    }

    /// `block` (stereo, 48 kHz) with `guest`'s talk mixed in, into `out`; false (and `out`
    /// untouched) while nobody talks to them.
    pub(super) fn mix(guest: Id, block: &[f32], out: &mut Vec<f32>) -> bool {
        let mut t = TALKS.lock();
        let Some((_, talk)) = t.iter_mut().find(|(g, _)| *g == guest) else { return false };
        out.clear();
        out.extend_from_slice(block);
        let step = crate::audio_host::LISTEN_RATE as f64 / 48_000.0;
        for frame in out.as_chunks_mut::<2>().0 {
            talk.phase += step;
            while talk.phase >= 1.0 {
                talk.phase -= 1.0;
                // (nothing come yet: silence, not the last sample held)
                talk.last = talk.mic.pop().map_or(0.0, |v| v as f32 / 32768.0);
            }
            frame[0] += talk.last;
            frame[1] += talk.last;
        }
        true
    }
}

/// The sound sent back to guests, at 48 kHz: one tap on the audio engine per guest that hears
/// something: the program without their own sound ([`Hears::Everyone`]: a true mix-minus) or the
/// program itself ([`Hears::Program`]). Taken only while that guest is on the call (`watch`).
mod returns {
    use super::*;

    static TAPS: Mutex<Vec<(Id, crate::audio_host::MixTap)>> = Mutex::new(Vec::new());

    fn make(id: Id, hears: Hears) -> Option<crate::audio_host::MixTap> {
        let key = id.to_string();
        let mut resampler = Resampler::default();
        let mut mixed = Vec::new();
        let send = move |block: &[f32], _ts: u64| {
            let at_48k = resampler.run(block, crate::audio_host::engine_rate());
            // the host talking to this guest alone (Talk held): their mic mixed in
            if talk::mix(id, at_48k, &mut mixed) {
                service().send_audio(&key, &mixed);
            } else {
                service().send_audio(&key, at_48k);
            }
        };
        match hears {
            Hears::Everyone => Some(crate::audio_host::tap_mix_minus(id, send)),
            Hears::Program => Some(crate::audio_host::tap_mix(0, send)),
            Hears::Silence => None,
        }
    }

    /// A guest's way of hearing changed.
    pub(super) fn set(id: Id, hears: Hears) {
        let new = make(id, hears);
        let old = {
            let mut t = TAPS.lock();
            let old = t.iter().position(|(i, _)| *i == id).map(|k| t.swap_remove(k));
            if let Some(tap) = new {
                t.push((id, tap));
            }
            old
        };
        drop(old);
    }

    pub(super) fn release(id: Id) {
        talk::set(id, None);
        let old = {
            let mut t = TAPS.lock();
            t.iter().position(|(i, _)| *i == id).map(|k| t.swap_remove(k))
        };
        drop(old);
    }

    /// Stereo from the engine's rate to 48 kHz (linear: the return is for listening along).
    #[derive(Default)]
    struct Resampler {
        out: Vec<f32>,
        /// The last frame of the previous block, and where the next output falls after it.
        last: [f32; 2],
        phase: f64,
    }

    impl Resampler {
        fn run(&mut self, block: &[f32], rate: u32) -> &[f32] {
            self.out.clear();
            if rate == 48_000 || rate == 0 {
                self.out.extend_from_slice(block);
                return &self.out;
            }
            let step = rate as f64 / 48_000.0;
            let frames = block.len() / 2;
            let at = |i: isize, c: usize, last: &[f32; 2]| if i < 0 { last[c] } else { block[i as usize * 2 + c] };
            // positions are measured from the previous block's last frame (index -1)
            let mut p = self.phase;
            while p < frames as f64 {
                let i = p.floor() as isize - 1;
                let f = (p - p.floor()) as f32;
                for c in 0..2 {
                    let a = at(i, c, &self.last);
                    let b = at(i + 1, c, &self.last);
                    self.out.push(a + (b - a) * f);
                }
                p += step;
            }
            self.phase = p - frames as f64;
            if frames > 0 {
                self.last = [block[(frames - 1) * 2], block[(frames - 1) * 2 + 1]];
            }
            &self.out
        }
    }
}
