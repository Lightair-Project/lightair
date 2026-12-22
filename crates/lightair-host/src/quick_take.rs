//! A quick recording (docs/plans/quick-record.md, step 3): the screen, a window or an area, with a
//! camera, a microphone and the computer's sound when they're wanted, each to its own file in a raw
//! take's folder. It has its own captures, encoders and sound: the open workspace, the mixer, a raw
//! take, a normal recording and a stream neither know of it nor are touched by it, and several can
//! run at once.
//!
//! ```no_run
//! use lightair_capture::screen::Target;
//! use lightair_host::quick_take::{Mic, QuickTake, Setup, State};
//!
//! let mut setup = Setup::new("/Movies/Lightair".into(), Target::Display("1".into()));
//! setup.mic = Some(Mic::default());
//! setup.system_sound = true;
//! let take = QuickTake::ready(setup); // as the countdown begins: captures and encoders open
//! while take.status().state == State::Preparing {} // (draw the countdown; watch for `Failed`)
//! take.start().unwrap(); // at its end: this moment is the first frame
//! take.pause();
//! take.resume();
//! take.stop(); // returns at once; `State::Done` has the folder once it's whole
//! ```
//!
//! Every call returns at once; [`QuickTake::status`] says what became of it. Dropping it stops and
//! keeps what's recorded.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use lightair_capture::screen::{self, Target};
use lightair_model::{Effect, ScreenZoomPointer};
use parking_lot::Mutex;

use crate::clock::now_ns;
use crate::quick_clock::FileClock;
pub use crate::quick_folder::Bubble;
use crate::quick_folder::{self, Heard, Made, Sidecars, Video};
use crate::quick_input::Input;
use crate::quick_picture::{self, Captured, Hub, PictureFile, Problem};
pub use crate::quick_sound::SoundFrom;
use crate::quick_sound::{SoundFile, SoundSource};

/// The fastest a quick recording is.
const MOST_FPS: u32 = 60;
/// How often its thread looks at everything (a moving window's place among it).
const TICK: Duration = Duration::from_millis(16);
/// How often what can wait is written.
const SAVE: Duration = Duration::from_secs(3);
/// How long a window or display may be missing before the recording ends.
const GONE: Duration = Duration::from_millis(600);
/// The room left on the disk to finish the files in: with less, it ends.
const ROOM: u64 = 100_000_000;

/// What to record.
pub struct Setup {
    /// Where its folder is made.
    pub folder: PathBuf,
    /// A display, a window or an area of a display.
    pub target: Target,
    /// Frames a second, at most 60; `None`: as often as the display is drawn, at most 60.
    pub fps: Option<u32>,
    pub camera: Option<Camera>,
    pub mic: Option<Mic>,
    pub system_sound: bool,
    /// How its zooms, pointer, clicks and keys are to look in the Editor (the last one used).
    pub look: ScreenZoomPointer,
    /// Pictures made elsewhere in place of the target's, and sound in place of the computer's: a
    /// check's, which must never show the person's own.
    pub fed_screen: Option<Arc<Hub>>,
    pub fed_system_sound: Option<SoundFrom>,
}

impl Setup {
    /// `target` alone, into a new folder in `folder`.
    pub fn new(folder: PathBuf, target: Target) -> Setup {
        Setup {
            folder,
            target,
            fps: None,
            camera: None,
            mic: None,
            system_sound: false,
            look: ScreenZoomPointer::default(),
            fed_screen: None,
            fed_system_sound: None,
        }
    }
}

/// The camera, recorded to its own file.
pub struct Camera {
    pub from: CameraFrom,
    /// The lines wanted (720, 1080…).
    pub height: Option<u32>,
    /// Where it is on the picture in the Editor.
    pub bubble: Bubble,
    /// Its background and other effects as the bubble shows them: kept beside the file, not in it.
    pub effects: Vec<Effect>,
}

impl Camera {
    pub fn device(id: impl Into<String>) -> Camera {
        Camera {
            from: CameraFrom::Device(id.into()),
            height: Some(1080),
            bubble: Bubble::default(),
            effects: Vec::new(),
        }
    }
}

pub enum CameraFrom {
    /// This machine's, by its id.
    Device(String),
    /// Pictures made elsewhere ([`Hub::give`]) at this many a second.
    Fed(Arc<Hub>, u32),
}

/// The microphone, recorded to its own file.
pub struct Mic(pub SoundFrom);

impl Default for Mic {
    /// The system's default input.
    fn default() -> Self {
        Mic(SoundFrom::Device { id: String::new(), channel: None })
    }
}

/// Where a quick recording is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Captures and encoders are opening.
    Preparing,
    /// [`QuickTake::start`] begins at once.
    Ready,
    Recording,
    Paused,
    /// Its files are being finished.
    Stopping,
    /// Stopped: its folder is whole.
    Done(Finished),
    /// Thrown away: its folder is in the Trash.
    Discarded,
    /// It couldn't be made ready or go on, in plain words; nothing is kept.
    Failed(String),
}

/// A finished recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub folder: PathBuf,
    pub duration_ms: u64,
    /// When it began (Unix time, ms).
    pub started_ms: i64,
    pub why: Ended,
}

impl Finished {
    /// It as an item for the Library.
    pub fn item(&self) -> Option<lightair_store::recordings::Item> {
        lightair_store::recordings::studio_take_item(&self.folder)
    }
}

/// Why a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Asked,
    WindowClosed,
    DisplayGone,
    DiskFull,
    /// A file couldn't be written, in the system's words.
    Problem(String),
}

/// One of its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// "Screen", "Camera", "Microphone" or "Computer sound".
    pub name: &'static str,
    pub bytes: u64,
    /// Its picture's size and rate; `None` for sound.
    pub picture: Option<(u32, u32, u32)>,
    /// Pictures (or frames of sound) written.
    pub frames: u64,
    /// Pictures that should be in it and aren't: the encoder was behind.
    pub lost: u64,
}

/// What to show of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    /// How much is recorded, its pauses left out.
    pub elapsed: Duration,
    pub parts: Vec<Part>,
    /// What's wrong though it goes on (a microphone unplugged, a camera that didn't open), in plain
    /// words.
    pub wrong: Vec<String>,
    /// Clicks and keys are in it (macOS: Input Monitoring is allowed); else only the pointer.
    pub clicks: bool,
    /// Its folder, once there's one.
    pub folder: Option<PathBuf>,
    /// From [`QuickTake::start`] to its first frame written to the file.
    pub first_frame: Option<Duration>,
}

impl Status {
    /// Bytes written so far.
    pub fn bytes(&self) -> u64 {
        self.parts.iter().map(|p| p.bytes).sum()
    }
}

/// How many record now (or are paused, or finishing their files).
static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// Whether any quick recording runs: the computer is kept awake, and quitting asks first. Any thread.
pub fn running() -> bool {
    RUNNING.load(Ordering::Acquire) > 0
}

/// Counted in [`RUNNING`] while it's held.
struct Counted;

impl Counted {
    fn new() -> Counted {
        RUNNING.fetch_add(1, Ordering::AcqRel);
        Counted
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

enum Ask {
    /// The clock changed: started, paused or went on.
    Look,
    Stop,
    Restart,
    Discard,
}

struct Shared {
    status: Mutex<Status>,
    /// The clock of the run that's ready or going (`None`: none is).
    clock: Mutex<Option<Arc<FileClock>>>,
}

/// A quick recording, from ready to done.
pub struct QuickTake {
    shared: Arc<Shared>,
    ask: Sender<Ask>,
    thread: Option<JoinHandle<()>>,
}

impl QuickTake {
    /// Opens the captures and encoders for `setup`, and makes the folder: [`State::Preparing`],
    /// then [`State::Ready`] (or [`State::Failed`]).
    pub fn ready(setup: Setup) -> QuickTake {
        let status = Status {
            state: State::Preparing,
            elapsed: Duration::ZERO,
            parts: Vec::new(),
            wrong: Vec::new(),
            clicks: false,
            folder: None,
            first_frame: None,
        };
        let shared = Arc::new(Shared { status: Mutex::new(status), clock: Mutex::new(None) });
        let (ask, asked) = unbounded();
        let s = shared.clone();
        let thread = quick_picture::thread("lightair-quick-take", move || run(setup, &s, &asked));
        let thread = match thread {
            Ok(t) => Some(t),
            Err(e) => {
                shared.status.lock().state = State::Failed(e);
                None
            }
        };
        QuickTake { shared, ask, thread }
    }

    /// Begins now: what's on screen at this moment is the first frame. Fails when it isn't ready.
    pub fn start(&self) -> Result<(), String> {
        let now = now_ns() as i64;
        let began = self.shared.clock.lock().as_ref().is_some_and(|c| c.start(now));
        if !began {
            return Err("The recording isn't ready yet.".into());
        }
        self.shared.status.lock().state = State::Recording;
        let _ = self.ask.send(Ask::Look);
        Ok(())
    }

    pub fn pause(&self) {
        let now = now_ns() as i64;
        if self.shared.clock.lock().as_ref().is_some_and(|c| c.pause(now)) {
            self.shared.status.lock().state = State::Paused;
        }
    }

    pub fn resume(&self) {
        let now = now_ns() as i64;
        if self.shared.clock.lock().as_ref().is_some_and(|c| c.resume(now)) {
            self.shared.status.lock().state = State::Recording;
            let _ = self.ask.send(Ask::Look);
        }
    }

    /// Ends now and finishes the files: [`State::Stopping`], then [`State::Done`]. One that hadn't
    /// begun is let go ([`State::Discarded`]).
    pub fn stop(&self) {
        let now = now_ns() as i64;
        if let Some(c) = self.shared.clock.lock().as_ref()
            && c.started().is_some()
        {
            c.end(now);
        }
        let _ = self.ask.send(Ask::Stop);
    }

    /// Puts what's recorded in the Trash and is made ready again: [`State::Preparing`], then
    /// [`State::Ready`], for [`QuickTake::start`] (after a countdown, say). The captures stay open.
    pub fn restart(&self) {
        let _ = self.ask.send(Ask::Restart);
    }

    /// Ends and puts what's recorded in the Trash: [`State::Discarded`].
    pub fn discard(&self) {
        let _ = self.ask.send(Ask::Discard);
    }

    pub fn status(&self) -> Status {
        let mut s = self.shared.status.lock().clone();
        if let Some(c) = self.shared.clock.lock().as_ref() {
            s.elapsed = Duration::from_nanos(c.length(now_ns() as i64).max(0) as u64);
        }
        s
    }

    /// Waits until its files are finished (at most `at_most`): as the app quits. Whether they are.
    pub fn wait(&self, at_most: Duration) -> bool {
        let until = Instant::now() + at_most;
        loop {
            if matches!(self.shared.status.lock().state, State::Done(_) | State::Discarded | State::Failed(_)) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for QuickTake {
    fn drop(&mut self) {
        self.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---------------------------------------------------------------- its thread

/// What's captured, over every run.
struct Sources {
    screen: Captured,
    /// A window's: the pixels of the display it was on as it was made ready.
    display: Option<(u32, u32)>,
    fps: u32,
    camera: Option<(Captured, u32)>,
    mic: Option<SoundSource>,
    system: Option<SoundSource>,
    /// What didn't open.
    wrong: Vec<String>,
}

/// What a camera is, kept from the setup for the document.
struct CameraSetup {
    device: String,
    bubble: Bubble,
    effects: Vec<Effect>,
}

/// One run: its folder and files.
struct Run {
    folder: PathBuf,
    clock: Arc<FileClock>,
    screen: PictureFile,
    camera: Option<PictureFile>,
    mic: Option<SoundFile>,
    system: Option<SoundFile>,
    input: Option<Input>,
    sidecars: Option<Sidecars>,
    /// When it began (Unix time, ms).
    began_ms: i64,
    counted: Option<Counted>,
    saved: Instant,
    /// When the disk was last looked at.
    room: Instant,
    /// The input log couldn't be written (said once).
    input_wrong: bool,
}

fn plain(e: &lightair_capture::Error, what: &str) -> String {
    use lightair_capture::Error as E;
    match e {
        E::Permission(_) => format!("{what} isn't allowed yet."),
        E::NotFound(_) => format!("{what} isn't there any more."),
        E::Unsupported(why) | E::Failed(why) => format!("{what} couldn't be recorded ({why})."),
    }
}

fn rate(setup: &Setup) -> u32 {
    let display = match &setup.target {
        Target::Display(d) | Target::Area(screen::Area { display: d, .. }) => screen::refresh_rate(d),
        _ => None,
    };
    setup.fps.unwrap_or_else(|| display.map_or(MOST_FPS, |r| r.round() as u32)).clamp(1, MOST_FPS)
}

fn open(setup: &mut Setup) -> Result<(Sources, Option<CameraSetup>), String> {
    let fps = rate(setup);
    let camera = setup.camera.take();
    let mic = setup.mic.take();
    let system = setup.fed_system_sound.take().or(setup.system_sound.then_some(SoundFrom::System));
    let kept = camera.as_ref().map(|c| CameraSetup {
        device: match &c.from {
            CameraFrom::Device(id) => id.clone(),
            CameraFrom::Fed(..) => String::new(),
        },
        bubble: c.bubble,
        effects: c.effects.clone(),
    });
    let fed = setup.fed_screen.take();
    let target = &setup.target;
    // all at once: a camera takes a second or more
    std::thread::scope(|s| {
        let camera = s.spawn(move || {
            camera.map(|c| match c.from {
                CameraFrom::Device(id) => quick_picture::camera(&id, c.height, fps as f64)
                    .map(|(c, r)| (c, (r.round() as u32).clamp(1, MOST_FPS))),
                CameraFrom::Fed(hub, fps) => quick_picture::fed(hub).map(|c| (c, fps.clamp(1, MOST_FPS))),
            })
        });
        let mic = s.spawn(move || mic.map(|m| SoundSource::open(m.0)));
        let system = s.spawn(move || system.map(SoundSource::open));
        let picture = match fed {
            Some(hub) => quick_picture::fed(hub),
            None => quick_picture::screen(target, fps),
        };
        let mut wrong = Vec::new();
        let camera = match camera.join().ok().flatten() {
            Some(Ok(c)) => Some(c),
            Some(Err(e)) => {
                wrong.push(plain(&e, "The camera"));
                None
            }
            None => None,
        };
        let mut sound = |s: Option<Result<SoundSource, String>>| match s {
            Some(Ok(s)) => Some(s),
            Some(Err(e)) => {
                wrong.push(e);
                None
            }
            None => None,
        };
        let mic = sound(mic.join().ok().flatten());
        let system = sound(system.join().ok().flatten());
        let what = match target {
            Target::Window(_) => "The window",
            _ => "The screen",
        };
        let picture = picture.map_err(|e| plain(&e, what))?;
        let kept = kept.filter(|_| camera.is_some());
        let on = matches!(target, Target::Window(_)).then(|| screen::display_of(target)).flatten();
        let display = on.map(|d| d.pixel_size);
        Ok((Sources { screen: picture, display, fps, camera, mic, system, wrong }, kept))
    })
}

impl Run {
    /// Makes a folder and every file in it ready.
    fn ready(setup: &Setup, sources: &Sources, camera: Option<&CameraSetup>) -> Result<Run, String> {
        if lightair_platform::files::free_bytes(&setup.folder).is_some_and(|f| f < ROOM * 3 / 2) {
            return Err("There's no room left on the disk to record to.".into());
        }
        let folder =
            quick_folder::make(&setup.folder).map_err(|e| format!("Couldn't make the recording's folder ({e})."))?;
        let made = Run::ready_in(&folder, setup, sources, camera);
        if made.is_err() {
            // (nothing's been recorded in it)
            let _ = std::fs::remove_dir_all(&folder);
        }
        made
    }

    fn ready_in(folder: &Path, setup: &Setup, sources: &Sources, camera: Option<&CameraSetup>) -> Result<Run, String> {
        let clock = Arc::new(FileClock::default());
        let document = quick_folder::document(&Made {
            target: &setup.target,
            size: sources.screen.native,
            display: sources.display,
            fps: sources.fps,
            look: &setup.look,
            camera: camera.map(|c| (c.device.clone(), c.bubble, c.effects.clone())),
        });
        let screen = PictureFile::ready(&sources.screen, &folder.join("screen.mp4"), sources.fps, &clock)?;
        let mut videos = vec![Video {
            kind: "screen",
            source: document.screen,
            file: screen.path.clone(),
            size: screen.size,
            native: sources.screen.native,
            fps: screen.fps,
        }];
        let camera = match &sources.camera {
            Some((c, fps)) => Some(PictureFile::ready(c, &folder.join("camera.mp4"), *fps, &clock)?),
            None => None,
        };
        if let (Some(f), Some(source), Some((c, _))) = (&camera, document.camera, &sources.camera) {
            let (file, native) = (f.path.clone(), c.native);
            videos.push(Video { kind: "camera", source, file, size: f.size, native, fps: f.fps });
        }
        let mut sounds = Vec::new();
        let mut sound =
            |s: &Option<SoundSource>, name: &'static str, file: &str| -> Result<Option<SoundFile>, String> {
                let Some(s) = s else { return Ok(None) };
                let f = s.ready(&folder.join(file), &clock)?;
                sounds.push(Heard { name, file: f.path.clone() });
                Ok(Some(f))
            };
        let mic = sound(&sources.mic, MIC, "microphone.wav")?;
        let system = sound(&sources.system, SYSTEM, "computer-sound.wav")?;
        let failed = |e: std::io::Error| format!("Couldn't write the recording's files ({e}).");
        let input =
            Input::ready(folder, document.screen, &setup.target, &sources.screen.hub, &clock).map_err(failed)?;
        let sidecars = Sidecars::new(folder, document, videos, sounds).map_err(failed)?;
        Ok(Run {
            folder: folder.to_path_buf(),
            clock,
            screen,
            camera,
            mic,
            system,
            input: Some(input),
            sidecars: Some(sidecars),
            began_ms: 0,
            counted: None,
            saved: Instant::now(),
            room: Instant::now(),
            input_wrong: false,
        })
    }

    fn pictures(&self) -> impl Iterator<Item = (&'static str, &PictureFile)> {
        std::iter::once(("Screen", &self.screen)).chain(self.camera.as_ref().map(|c| ("Camera", c)))
    }

    fn sounds(&self) -> impl Iterator<Item = (&'static str, &SoundFile)> {
        self.mic.as_ref().map(|m| (MIC, m)).into_iter().chain(self.system.as_ref().map(|s| (SYSTEM, s)))
    }

    fn wake(&self) {
        self.pictures().for_each(|(_, p)| p.wake());
    }

    fn parts(&self) -> Vec<Part> {
        let pictures = self.pictures().map(|(name, p)| Part {
            name,
            bytes: p.progress.bytes.load(Ordering::Relaxed),
            picture: Some((p.size.0, p.size.1, p.fps)),
            frames: p.progress.frames.load(Ordering::Relaxed),
            lost: p.lost(),
        });
        let sounds = self.sounds().map(|(name, s)| Part {
            name,
            bytes: s.progress.bytes.load(Ordering::Relaxed),
            picture: None,
            frames: s.progress.frames.load(Ordering::Relaxed),
            lost: 0,
        });
        pictures.chain(sounds).collect()
    }

    /// Looks after it; why it can't go on, when it can't.
    fn tick(&mut self, sources: &Sources, target: &Target) -> Option<Ended> {
        if let Some(input) = &mut self.input
            && let Err(e) = input.tick()
        {
            if let Problem::DiskFull = Problem::of(&e) {
                return Some(Ended::DiskFull);
            }
            if !std::mem::replace(&mut self.input_wrong, true) {
                tracing::warn!(%e, "quick recording: the pointer, clicks and keys couldn't be written");
            }
        }
        let gone = match target {
            Target::Window(_) => Ended::WindowClosed,
            _ => Ended::DisplayGone,
        };
        if self.input.as_ref().and_then(Input::gone_for).is_some_and(|g| g > GONE) {
            return Some(gone);
        }
        if let Some(why) = sources.screen.hub.ended() {
            // (still there: the system took the capture away, or the person did from its menu)
            let there = screen::place(target).is_some();
            return Some(if there { Ended::Problem(format!("the screen's capture was stopped: {why}")) } else { gone });
        }
        let started = self.clock.started()?;
        if self.counted.is_none() {
            self.counted = Some(Counted::new());
            // (as it begins, so one cut short at once is a take too)
            self.began_ms = chrono::Utc::now().timestamp_millis() - (now_ns() as i64 - started) / 1_000_000;
            if let Some(s) = &mut self.sidecars {
                s.started_ms = self.began_ms;
            }
            self.saved = Instant::now() - SAVE;
        }
        let progress = self.pictures().map(|(_, p)| &p.progress).chain(self.sounds().map(|(_, s)| &s.progress));
        for p in progress {
            match p.problem() {
                Some(Problem::DiskFull) => return Some(Ended::DiskFull),
                Some(Problem::Other(why)) => return Some(Ended::Problem(why)),
                None => {}
            }
        }
        if self.room.elapsed() >= Duration::from_millis(500) {
            self.room = Instant::now();
            if lightair_platform::files::free_bytes(&self.folder).is_some_and(|f| f < ROOM) {
                return Some(Ended::DiskFull);
            }
        }
        if self.saved.elapsed() >= SAVE {
            self.saved = Instant::now();
            if let Some(Err(e)) = self.sidecars.as_ref().map(|s| s.save(&self.clock)) {
                tracing::warn!(%e, "quick recording: its take couldn't be written yet");
            }
        }
        None
    }

    /// Finishes its files (its clock has ended); how long it is (ms). `keep`: its sidecars are written
    /// too.
    fn finish(&mut self, keep: bool) -> std::io::Result<u64> {
        self.wake();
        self.screen.finish();
        if let Some(c) = &mut self.camera {
            c.finish();
        }
        for s in [&mut self.mic, &mut self.system].into_iter().flatten() {
            s.finish();
        }
        if let Some(Err(e)) = self.input.take().map(Input::finish) {
            tracing::warn!(%e, "quick recording: the pointer, clicks and keys couldn't all be written");
        }
        match self.sidecars.take().filter(|_| keep) {
            Some(s) => s.finish(&self.clock),
            None => Ok(0),
        }
    }

    /// Ends it and puts its folder in the Trash (one that never began is deleted: it's empty).
    fn throw_away(mut self) -> Result<(), String> {
        let began = self.clock.started().is_some();
        self.clock.end(now_ns() as i64);
        let _ = self.finish(false);
        let folder = self.folder;
        let done = if began { lightair_platform::files::trash(&folder) } else { std::fs::remove_dir_all(&folder) };
        done.map_err(|e| {
            format!("The recording couldn't be put in the Trash ({e}): it's still in {}.", folder.display())
        })
    }
}

const MIC: &str = "Microphone";
const SYSTEM: &str = "Computer sound";

fn discarded(shared: &Shared) {
    let mut s = shared.status.lock();
    (s.state, s.folder) = (State::Discarded, None);
    s.parts.clear();
}

fn run(mut setup: Setup, shared: &Shared, asked: &Receiver<Ask>) {
    let fail = |why: String| {
        tracing::warn!(why, "quick recording: failed");
        *shared.clock.lock() = None;
        shared.status.lock().state = State::Failed(why);
    };
    let (sources, camera) = match open(&mut setup) {
        Ok(s) => s,
        Err(why) => return fail(why),
    };
    let ready = || {
        let run = Run::ready(&setup, &sources, camera.as_ref())?;
        *shared.clock.lock() = Some(run.clock.clone());
        let mut s = shared.status.lock();
        s.folder = Some(run.folder.clone());
        s.clicks = run.input.as_ref().is_some_and(Input::listening);
        s.first_frame = None;
        s.parts = run.parts();
        s.wrong = sources.wrong.clone();
        s.state = State::Ready;
        Ok(run)
    };
    let mut run = match ready() {
        Ok(r) => r,
        Err(why) => return fail(why),
    };
    let ended = loop {
        match asked.recv_timeout(TICK) {
            Ok(Ask::Look) => run.wake(),
            Ok(Ask::Stop) | Err(RecvTimeoutError::Disconnected) => break Ended::Asked,
            Ok(Ask::Discard) => {
                shared.status.lock().state = State::Stopping;
                *shared.clock.lock() = None;
                let thrown = run.throw_away();
                match thrown {
                    Ok(()) => discarded(shared),
                    Err(why) => fail(why),
                }
                return;
            }
            Ok(Ask::Restart) => {
                shared.status.lock().state = State::Preparing;
                *shared.clock.lock() = None;
                if let Err(why) = run.throw_away() {
                    return fail(why);
                }
                run = match ready() {
                    Ok(r) => r,
                    Err(why) => return fail(why),
                };
                continue;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Some(why) = run.tick(&sources, &setup.target) {
            break why;
        }
        let first = run.screen.progress.first_ns.load(Ordering::Relaxed) as i64;
        let mut s = shared.status.lock();
        s.parts = run.parts();
        s.wrong.clone_from(&sources.wrong);
        if let Some((c, _)) = &sources.camera
            && c.hub.ended().is_some()
        {
            s.wrong.push("The camera stopped: its last picture stays.".into());
        }
        for (source, name) in [(&sources.mic, "The microphone"), (&sources.system, "The computer's sound")] {
            if let Some(why) = source.as_ref().and_then(SoundSource::wrong) {
                s.wrong.push(format!("{name} isn't recorded now ({why})."));
            }
        }
        if s.first_frame.is_none()
            && first > 0
            && let Some(start) = run.clock.started()
        {
            s.first_frame = Some(Duration::from_nanos((first - start).max(0) as u64));
        }
    };
    if run.clock.started().is_none() {
        *shared.clock.lock() = None;
        let thrown = run.throw_away();
        match (ended, thrown) {
            (_, Err(why)) => fail(why),
            (Ended::Asked, _) => discarded(shared),
            (Ended::WindowClosed, _) => fail("The window was closed.".into()),
            (Ended::DisplayGone, _) => fail("The display was unplugged.".into()),
            (Ended::DiskFull, _) => fail("There's no room left on the disk to record to.".into()),
            (Ended::Problem(why), _) => fail(why),
        }
        return;
    }
    run.clock.end(now_ns() as i64);
    shared.status.lock().state = State::Stopping;
    // (its captures go on until its files have what was captured before the end)
    let length = run.finish(true);
    let problem = run.pictures().find_map(|(_, p)| p.progress.problem());
    let problem = problem.or_else(|| run.sounds().find_map(|(_, s)| s.progress.problem()));
    let why = match (ended, problem) {
        (Ended::Asked, Some(Problem::DiskFull)) => Ended::DiskFull,
        (Ended::Asked, Some(Problem::Other(why))) => Ended::Problem(why),
        (ended, _) => ended,
    };
    let elapsed = shared.clock.lock().as_ref().map_or(0, |c| (c.length(now_ns() as i64) / 1_000_000) as u64);
    let (duration_ms, why) = match length {
        Ok(ms) => (ms, why),
        Err(e) => (
            elapsed,
            if Problem::of(&e) == Problem::DiskFull { Ended::DiskFull } else { Ended::Problem(e.to_string()) },
        ),
    };
    tracing::info!(folder = %run.folder.display(), duration_ms, ?why, "quick recording: finished");
    let mut s = shared.status.lock();
    s.parts = run.parts();
    s.state = State::Done(Finished { folder: run.folder.clone(), duration_ms, started_ms: run.began_ms, why });
}
