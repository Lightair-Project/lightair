//! A media source's runtime (`ffmpeg_source`, the OBS-compatible id): every media file and
//! stream a source plays, a playlist's files one after another, the soundboard's pads, and the
//! Library's player, on macOS and Windows alike.
//!
//! In order, while the source is on air:
//! 1. Lightair's own reader ([`crate::media_source`]): local files of every container it reads,
//!    HTTP(S), HLS and live inputs (SRT, UDP and RTP, RTMP, RTSP), in real time, at any speed,
//!    decoded on the GPU.
//! 2. Windows: Media Foundation's source reader (`media_runtime_mf.rs`) for a local file at
//!    normal speed the reader refuses, until the reader's Direct3D 11 path has been checked on
//!    Windows machines (then it goes, as macOS's AVFoundation player went).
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

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use lightair_model::Id;
use parking_lot::Mutex;

use crate::media::{MediaStateCode, state};
use crate::media_source::{self, CantRead};

#[cfg(windows)]
#[path = "media_runtime_mf.rs"]
mod mf;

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
    /// Deinterlacing (`deinterlace`, `field_order`): changed without playing again.
    pub deinterlace: crate::deinterlace::Setting,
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
            deinterlace: crate::deinterlace::Setting::from_json(s),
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
            deinterlace: Default::default(),
        }
    }
}

/// A run of the reader, stopped as it drops.
struct Run {
    stop: Arc<AtomicBool>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Control {
    settings: Settings,
    run: Option<Run>,
    state: MediaStateCode,
    /// Where it plays from (ms into the file) and since when; where it was when paused.
    from_ms: i64,
    since: Option<Instant>,
    /// How fast it plays now (Media Foundation's reader plays at normal speed only).
    speed: f64,
    /// The picture's size and the file's length, once probed.
    size: (u32, u32),
    duration_ms: i64,
    /// Why Lightair's reader can't read the file.
    cant: Option<CantRead>,
}

/// One media source played through Lightair's reader.
pub struct MediaRuntime {
    id: Id,
    rate: u32,
    control: Arc<Mutex<Control>>,
    /// Where its sound goes instead of the mixer (the Library's player).
    sound_to: Option<SoundTo>,
}

/// Where a player's sound goes instead of the mixer: stereo, interleaved, at the rate given, in
/// real time.
pub type SoundTo = Arc<dyn Fn(&[f32], u32) + Send + Sync>;

impl MediaRuntime {
    pub fn new(id: Id, settings: Settings, rate: u32) -> MediaRuntime {
        // its sound into a track of the mixer
        crate::audio_host::feed_slot(id);
        MediaRuntime::make(id, settings, rate, None)
    }

    /// A player whose sound goes to `sound_to`, not into the mixer (not a document's source).
    pub fn with_sound_to(id: Id, settings: Settings, rate: u32, sound_to: SoundTo) -> MediaRuntime {
        MediaRuntime::make(id, settings, rate, Some(sound_to))
    }

    fn make(id: Id, settings: Settings, rate: u32, sound_to: Option<SoundTo>) -> MediaRuntime {
        crate::deinterlace::set(id, settings.deinterlace);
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
        MediaRuntime { id, rate, control: Arc::new(Mutex::new(control)), sound_to }
    }

    /// New settings: a new file or stream plays from the start (when it's playing).
    pub fn update(&self, settings: Settings) {
        let mut c = self.control.lock();
        let reopen = c.settings.input != settings.input
            || c.settings.looping != settings.looping
            || c.settings.speed != settings.speed
            || c.settings.local != settings.local;
        crate::deinterlace::set(self.id, settings.deinterlace);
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

    /// Starts playing at `from_ms`: Lightair's reader, or (Windows) Media Foundation's for a file
    /// it refuses; an error state with the reason when neither reads it.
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
                c.run = Some(Run { stop });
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
                tracing::info!(id = %self.id, input = %settings.input, "media: Lightair's reader can't play it ({e})");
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
                c.run = Some(Run { stop });
                c.from_ms = from_ms;
                c.since = Some(Instant::now());
                c.speed = 1.0;
                c.state = state::PLAYING;
                c.cant = None;
                media_source::note(Some(self.id), &settings.input, None);
                return;
            }
        }
        tracing::warn!(id = %self.id, input = %settings.input, "media: nothing here reads it");
        c.state = state::ERROR;
        c.since = None;
        media_source::note(Some(self.id), &settings.input, c.cant.clone());
    }
}

impl Drop for MediaRuntime {
    fn drop(&mut self) {
        self.control.lock().run = None;
        crate::frames::forget(self.id);
        media_source::forget(self.id);
        crate::deinterlace::forget(self.id);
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
