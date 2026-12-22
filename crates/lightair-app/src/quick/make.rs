//! Making a quick recording's video, in the background: one at a time, on a thread of its own, by the
//! Editor's exporter from the project Edit would open (`editor::take_player`, `style`).
//!
//! It begins at once, but for two things. While a stream runs nothing is made until it's asked for (a
//! button of the card), and then no faster than it plays. While another quick recording runs, what
//! nobody asked for waits: the two would share the media engine, and a recording's lost pictures
//! can't be had again.
//!
//! The video is written inside the recording's folder and moved out beside it, under the folder's
//! name, once it has been [`prove`]n: the recordings folder never holds half a one. What isn't
//! made when Lightair quits is remembered (`Kept::pending`) and made after the next start.
//!
//! **Raw off**: the parts are deleted once the video is proven and its card has gone ([`Job::left`]),
//! for good and not into the Trash. They're gigabytes the person asked not to keep, the Trash would
//! keep them all the same, and what was wanted of them is the video, checked again just before.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use lightair_host::outputs::runtime;
use lightair_host::quick_take;
use lightair_model::Id;
use lightair_render::media;
use lightair_render::sequence::{Media, MediaKind, Project};
use lightair_store::recordings::{File, Index, Item, Kind, is_raw_folder, studio_take_item, thumbnails_dir};

use super::after::Mark;
use super::style;
use crate::editor::take_player::{Film, project_of};

/// The still's width, in pixels: the card's picture twice over.
const STILL: u32 = 672;
/// Room to leave on the disk (bytes).
const ROOM: u64 = 200_000_000;
/// How many starts of Lightair try to make a video that never gets made.
const TRIES: u32 = 3;

/// Where a video is.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Not asked for yet: the disk was full, or it couldn't be made.
    Not,
    /// Its turn hasn't come.
    Waiting,
    Making,
    /// Made and proven.
    Made(PathBuf),
    /// Why not, in plain words.
    Failed(String),
}

/// A quick recording's video.
pub struct Job {
    /// The recording's folder (gone, perhaps, when only its video was kept).
    pub folder: PathBuf,
    pub duration_ms: u64,
    stage: Mutex<Stage>,
    /// Thousandths made.
    done: AtomicU32,
    /// A button waits for it.
    asked: AtomicBool,
    /// Its card has gone: with Raw off, so may its parts.
    left: AtomicBool,
    /// Edit was pressed: its parts stay.
    keep: AtomicBool,
    project: OnceLock<Option<Project>>,
    still: OnceLock<Option<image::RgbaImage>>,
}

struct Queue {
    waiting: VecDeque<Arc<Job>>,
    now: Option<Arc<Job>>,
    running: bool,
    quitting: bool,
}

static QUEUE: LazyLock<(Mutex<Queue>, Condvar)> = LazyLock::new(|| {
    (Mutex::new(Queue { waiting: VecDeque::new(), now: None, running: false, quitting: false }), Condvar::new())
});

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// A stream is on air: nothing is made that nobody asked for. (A check says so itself.)
static LIVE: AtomicBool = AtomicBool::new(false);

pub fn live(on: bool) {
    LIVE.store(on, Ordering::Relaxed);
    QUEUE.1.notify_all();
}

fn on_air() -> bool {
    LIVE.load(Ordering::Relaxed) || runtime().any_stream_running()
}

impl Job {
    /// The recording in `folder`, as it is on the disk now: its video made or not. `video`: where that
    /// was, for one whose folder is gone. `None` when nothing is left of it.
    pub fn of(folder: &Path, video: Option<&Path>) -> Option<Arc<Job>> {
        let queued = {
            let q = queue();
            q.now.iter().chain(&q.waiting).find(|j| j.folder == folder).cloned()
        };
        if queued.is_some() {
            return queued;
        }
        let mark = Mark::read(folder);
        let video =
            mark.as_ref().and_then(|m| m.video.clone()).or(video.map(Path::to_path_buf)).filter(|v| v.is_file());
        let parts = studio_take_item(folder);
        let duration_ms = match (&parts, &video) {
            (Some(p), _) => p.duration_ms.unwrap_or(0),
            (None, Some(v)) => Media::from_file(v).ok()?.duration_ms,
            (None, None) => return None,
        };
        Some(Job::new(folder, duration_ms, video.map_or(Stage::Not, Stage::Made)))
    }

    fn new(folder: &Path, duration_ms: u64, stage: Stage) -> Arc<Job> {
        Arc::new(Job {
            folder: folder.to_path_buf(),
            duration_ms,
            stage: Mutex::new(stage),
            done: AtomicU32::new(0),
            asked: AtomicBool::new(false),
            left: AtomicBool::new(false),
            keep: AtomicBool::new(false),
            project: OnceLock::new(),
            still: OnceLock::new(),
        })
    }

    pub fn stage(&self) -> Stage {
        self.stage.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, stage: Stage) {
        *self.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage;
    }

    /// How much of it is made, in thousandths.
    pub fn done(&self) -> u32 {
        self.done.load(Ordering::Relaxed)
    }

    pub fn video(&self) -> Option<PathBuf> {
        match self.stage() {
            Stage::Made(v) => Some(v),
            _ => None,
        }
    }

    /// Whether its parts are still there.
    pub fn has_parts(&self) -> bool {
        self.folder.join("take.json").is_file()
    }

    /// Has it made (again, after it failed), when its turn comes.
    pub fn make(self: &Arc<Self>) {
        if matches!(self.stage(), Stage::Waiting | Stage::Making | Stage::Made(_)) {
            return;
        }
        self.done.store(0, Ordering::Relaxed);
        self.set(Stage::Waiting);
        let mut q = queue();
        q.waiting.push_back(self.clone());
        if !std::mem::replace(&mut q.running, true) {
            drop(q);
            let made = std::thread::Builder::new().name("quick-video".into()).spawn(work);
            if let Err(e) = made {
                queue().running = false;
                self.set(Stage::Failed(e.to_string()));
            }
        }
        QUEUE.1.notify_all();
    }

    /// Someone waits for it: it's made now, live or not.
    pub fn ask(self: &Arc<Self>) {
        self.asked.store(true, Ordering::Relaxed);
        self.make();
        QUEUE.1.notify_all();
    }

    /// Edit was pressed: every part stays.
    pub fn keep_parts(&self) {
        self.keep.store(true, Ordering::Relaxed);
        Mark::change(&self.folder, |m| m.keep = true);
    }

    /// Its card has gone (or there never was one).
    pub fn left(self: &Arc<Self>) {
        if self.left.swap(true, Ordering::Relaxed) {
            return;
        }
        if matches!(self.stage(), Stage::Made(_)) {
            let job = self.clone();
            std::thread::spawn(move || job.let_parts_go());
        }
    }

    /// Its card is back.
    pub fn back(&self) {
        self.left.store(false, Ordering::Relaxed);
    }

    /// The recording's Library item and its project, read once.
    pub fn project(&self) -> Option<&Project> {
        self.project.get_or_init(|| project_in(&self.folder, self.video())).as_ref()
    }

    /// The card's picture: the video about where the Library takes its own.
    pub fn still(&self) -> Option<&image::RgbaImage> {
        let make = || -> Option<image::RgbaImage> {
            let at = 3_000.min(self.duration_ms / 2);
            if self.has_parts()
                && let Some(p) = self.project()
            {
                parts_read(p).ok()?;
                return Film::of(p)?.picture(outside_zooms(p, at), STILL);
            }
            let video = self.video()?;
            let m = Media::from_file(&video).ok()?;
            let size = (STILL, (STILL * m.height / m.width.max(1)).max(2) & !1);
            image::RgbaImage::from_raw(size.0, size.1, media::frame_at(&video, at, size).ok()?)
        };
        self.still.get_or_init(make).as_ref()
    }

    /// Whether it may go on now; as slow as it plays beside something that's live or recorded.
    fn pace(&self) -> Pace {
        let asked = self.asked.load(Ordering::Relaxed);
        let (live, recording) = (on_air(), quick_take::running());
        if !asked && (live || recording) {
            return Pace::Wait;
        }
        if live || recording || runtime().any_recording_running() { Pace::Played } else { Pace::Free }
    }

    /// It's an older one nobody waits for, and one with a card waits: that's made first.
    fn gives_way(&self) -> bool {
        let old = |j: &Job| j.left.load(Ordering::Relaxed) && !j.asked.load(Ordering::Relaxed);
        old(self) && queue().waiting.iter().any(|j| !old(j) && !matches!(j.pace(), Pace::Wait))
    }

    fn run(&self) -> Result<PathBuf, Stop> {
        let _ = std::fs::remove_file(self.folder.join(HALF));
        let project = self.project().ok_or("Its files couldn't be read.")?;
        let film = Film::of(project).ok_or("Its files couldn't be read.")?;
        parts_read(project)?;
        let settings = project.canvases[0].sequence.export.unwrap_or_default();
        let sound = settings.audio.is_some();
        let needs = settings.estimate(film.size(), film.fps(), film.duration_ms()).unwrap_or(0);
        let free = || lightair_platform::files::free_bytes(&self.folder).unwrap_or(u64::MAX);
        if free() < ROOM + needs / 2 {
            return Err(NO_ROOM.into());
        }
        let half = self.folder.join(HALF);
        let frame = Duration::from_secs_f64(1.0 / film.fps().max(1.0));
        let mut last = Instant::now();
        let mut stopped = None;
        let began = Instant::now();
        let written = film.export(&project.name, &half, |f| {
            self.done.store((f * 1000.0) as u32, Ordering::Relaxed);
            loop {
                if queue().quitting {
                    stopped = Some(Stop::Quitting);
                    return false;
                }
                if self.gives_way() {
                    stopped = Some(Stop::GivesWay);
                    return false;
                }
                match self.pace() {
                    Pace::Wait => std::thread::sleep(Duration::from_millis(100)),
                    Pace::Played => {
                        std::thread::sleep(frame.saturating_sub(last.elapsed()));
                        break;
                    }
                    Pace::Free => break,
                }
            }
            last = Instant::now();
            true
        });
        if let Some(why) = stopped {
            return Err(why);
        }
        let written = written.map_err(|e| if free() < ROOM { NO_ROOM.to_string() } else { e })?;
        tracing::info!(
            seconds = began.elapsed().as_secs_f32(),
            size = ?film.size(),
            fps = film.fps(),
            ms = film.duration_ms(),
            "quick record: the video is made"
        );
        prove(&written, film.size(), film.duration_ms(), sound)?;
        let to = beside(&self.folder);
        std::fs::rename(&written, &to).map_err(|e| e.to_string())?;
        Ok(to)
    }

    /// The video is made and proven: it's kept in the folder's mark, and in the Library with the parts.
    fn file(&self, video: &Path) {
        let mark = Mark::change(&self.folder, |m| m.video = Some(video.to_path_buf()));
        // (the recording says which video is its own, as Record's do: added to a Library again, it's one item)
        if let Some(name) = video.file_name() {
            say_video(&self.folder, &name.to_string_lossy());
        }
        let Some((workspace, id)) = mark.and_then(|m| Some((m.workspace?, m.item?))) else { return };
        let still = self.still().and_then(|s| {
            let dir = thumbnails_dir(&workspace);
            std::fs::create_dir_all(&dir).ok()?;
            let to = dir.join(format!("{id}-quick.png"));
            s.save_with_format(&to, image::ImageFormat::Png).ok().map(|_| to)
        });
        change_item(&workspace, id, |i| {
            if !i.files.iter().any(|f| f.path == video) {
                i.files.push(File { program: true, ..File::new(video.to_path_buf()) });
            }
            if still.is_some() {
                i.thumbnail = still;
            }
        });
    }

    /// With Raw off, deletes the parts: once the card has gone, never before the video has opened again.
    fn let_parts_go(&self) {
        let Stage::Made(video) = self.stage() else { return };
        if !self.left.load(Ordering::Relaxed) {
            return;
        }
        let Some(mark) = Mark::read(&self.folder) else { return };
        if mark.raw || mark.keep || self.keep.load(Ordering::Relaxed) {
            return;
        }
        let quick = std::fs::read(self.folder.join("take.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|t| t["quick"] == true);
        if !quick || !is_raw_folder(&self.folder) || video.starts_with(&self.folder) {
            return;
        }
        if !self.project().is_some_and(|p| parts_whole(p, &self.folder)) {
            return tracing::warn!(
                "quick record: the parts stay, one of them is missing or shorter than the recording"
            );
        }
        let sizes = self.project().map(|p| {
            let s = &p.canvases[0].sequence;
            (s.size, s.duration_ms(), s.export.is_some_and(|e| e.audio.is_some()))
        });
        let sound = match sizes {
            Some((size, ms, sound)) => prove(&video, size, ms, sound),
            None => Err("its parts can't be read".into()),
        };
        if let Err(why) = sound {
            return tracing::warn!(why, "quick record: the parts stay, the video didn't open again");
        }
        if let (Some(workspace), Some(id)) = (&mark.workspace, mark.item) {
            // (first, so the Library never has an item without its files)
            change_item(workspace, id, |i| {
                i.kind = Kind::Recording;
                i.files = vec![File { program: true, ..File::new(video.clone()) }];
            });
        }
        match std::fs::remove_dir_all(&self.folder) {
            Ok(()) => {
                tracing::info!("quick record: Raw is off, the parts are gone");
                tell(None);
            }
            Err(e) => tracing::warn!(%e, "quick record: the parts couldn't all be deleted"),
        }
    }
}

/// Why a video wasn't made.
enum Stop {
    /// In plain words.
    Failed(String),
    /// Lightair quits: it's made after the next start.
    Quitting,
    /// Another's turn: it's made after that.
    GivesWay,
}

impl<T: Into<String>> From<T> for Stop {
    fn from(why: T) -> Stop {
        Stop::Failed(why.into())
    }
}

enum Pace {
    Wait,
    Played,
    Free,
}

const HALF: &str = "video.mp4";
const NO_ROOM: &str = "There isn't enough room on the disk.";

/// A recording's project, dressed; it's the one Edit opens. One whose parts are gone is its `video`.
fn project_in(folder: &Path, video: Option<PathBuf>) -> Option<Project> {
    let Some(mut item) = studio_take_item(folder) else {
        let video = video?;
        let title = video.file_stem()?.to_string_lossy().into_owned();
        return project_of(&Item::new(Kind::Recording, title, vec![File::new(video)], 0), None);
    };
    if let Some(id) = Mark::read(folder).and_then(|m| m.item) {
        item.id = id;
    }
    let mut p = project_of(&item, None)?;
    style::mark(&mut p, folder);
    Some(p)
}

/// Names the finished video in the recording's `take.json`.
fn say_video(folder: &Path, name: &str) {
    let at = folder.join("take.json");
    let read = std::fs::read(&at).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let Some(mut take) = read.filter(serde_json::Value::is_object) else { return };
    take["program"] = serde_json::json!([{ "file": name }]);
    let part = folder.join("take.part");
    let written = serde_json::to_vec_pretty(&take).map_err(std::io::Error::from).and_then(|b| std::fs::write(&part, b));
    if let Err(e) = written.and_then(|()| std::fs::rename(&part, &at)) {
        tracing::warn!(%e, "quick record: the recording couldn't say which video is its own");
    }
}

/// Whether the recording's screen can be read: without it, or from a damaged file, the video would be
/// black.
fn parts_read(p: &Project) -> Result<(), String> {
    if !p.media.iter().any(|m| m.screen.is_some()) {
        return Err("The screen's file can't be read.".into());
    }
    for m in p.media.iter().filter(|m| m.kind == MediaKind::Video) {
        media::frame_at(&m.path, m.duration_ms / 2, (64, 64)).map_err(|e| format!("{} can't be read: {e}", m.name))?;
    }
    Ok(())
}

/// Whether every file the recording in `folder` has is in its project and lasts as long as it does: with
/// one missing or ending early, its video isn't all there was.
fn parts_whole(p: &Project, folder: &Path) -> bool {
    let take: serde_json::Value =
        std::fs::read(folder.join("take.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let named = |list: &serde_json::Value, of: fn(&serde_json::Value) -> Option<&str>| -> Vec<PathBuf> {
        list.as_array().into_iter().flatten().filter_map(of).map(|f| folder.join(f)).collect()
    };
    let mut files = named(&take["video"], |v| v["file"].as_str());
    files.extend(named(&take["audio"], |a| a.as_str()));
    let ms = p.canvases[0].sequence.duration_ms();
    files.iter().all(|f| p.media.iter().any(|m| m.path == *f && m.duration_ms + 500 >= ms))
}

/// The moment nearest `at` that no zoom is in: the whole picture says best what was recorded.
fn outside_zooms(p: &Project, at: u64) -> u64 {
    let seq = &p.canvases[0].sequence;
    // (a zoom is still going out for a moment after it)
    let zoomed = |t: u64| seq.zooms.iter().any(|z| z.start_ms <= t + 100 && t < z.end_ms + 1_200);
    let end = seq.duration_ms().saturating_sub(1);
    let free = (0..=end / 100).map(|n| n * 100).filter(|t| !zoomed(*t));
    free.min_by_key(|t| t.abs_diff(at)).unwrap_or(at)
}

/// The video's place: beside the folder, with its name.
fn beside(folder: &Path) -> PathBuf {
    let stem = folder.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Quick".into());
    let dir = folder.parent().unwrap_or(folder);
    (1..)
        .map(|n| if n == 1 { dir.join(format!("{stem}.mp4")) } else { dir.join(format!("{stem} {n}.mp4")) })
        .find(|p| !p.exists())
        .unwrap_or_else(|| dir.join(format!("{stem}.mp4")))
}

/// Whether the file at `video` is what it should be: its size, its length (to a fifth of a second), its
/// sound, and pictures that come out of it at the beginning, in the middle and at the end.
pub fn prove(video: &Path, size: (u32, u32), ms: u64, sound: bool) -> Result<(), String> {
    let m = Media::from_file(video).map_err(|e| e.to_string())?;
    if (m.width, m.height) != size {
        return Err(format!("the video is {} × {}, not {} × {}", m.width, m.height, size.0, size.1));
    }
    if m.duration_ms.abs_diff(ms) > 200 {
        return Err(format!("the video is {} ms long, not {ms}", m.duration_ms));
    }
    if sound && m.audio.is_empty() && media::audio_tracks(video).is_empty() {
        return Err("the video has no sound".into());
    }
    let small = ((size.0 / 8).max(2) & !1, (size.1 / 8).max(2) & !1);
    for at in [0, ms / 2, ms.saturating_sub(100)] {
        let picture = media::frame_at(video, at, small).map_err(|e| e.to_string())?;
        if picture.len() < (small.0 * small.1 * 4) as usize {
            return Err(format!("the video has no picture at {at} ms"));
        }
    }
    Ok(())
}

/// Something changed since last asked, and the videos made since: their recording's folder, and where
/// they are.
static NEWS: Mutex<Option<Vec<(PathBuf, PathBuf)>>> = Mutex::new(None);

fn tell(made: Option<(PathBuf, PathBuf)>) {
    NEWS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().extend(made);
}

/// The videos made since last asked; `None`: nothing changed.
pub fn news() -> Option<Vec<(PathBuf, PathBuf)>> {
    NEWS.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn change_item(workspace: &Path, id: Id, f: impl FnOnce(&mut Item)) {
    let mut index = Index::load(workspace);
    let Some(item) = index.get_mut(id) else { return };
    f(item);
    match index.save(workspace) {
        Ok(()) => tell(None),
        Err(e) => tracing::warn!(%e, "quick record: the Library couldn't be written"),
    }
}

fn work() {
    loop {
        let job = {
            let mut q = queue();
            loop {
                if q.quitting {
                    q.running = false;
                    return;
                }
                // (what's asked for first, then one with a card, then the oldest that may)
                let find = |f: &dyn Fn(&Job) -> bool| q.waiting.iter().position(|j| f(j));
                let may = |j: &Job| !matches!(j.pace(), Pace::Wait);
                let next = find(&|j| j.asked.load(Ordering::Relaxed))
                    .or_else(|| find(&|j| !j.left.load(Ordering::Relaxed) && may(j)))
                    .or_else(|| find(&may));
                if let Some(job) = next.and_then(|n| q.waiting.remove(n)) {
                    q.now = Some(job.clone());
                    break job;
                }
                if q.waiting.is_empty() {
                    q.running = false;
                    return;
                }
                q = QUEUE.1.wait_timeout(q, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            }
        };
        job.set(Stage::Making);
        // (a picture that can't be drawn is this video's problem, not the next one's)
        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()))
            .unwrap_or_else(|_| Err("It couldn't be drawn.".into()));
        let mut again = false;
        match made {
            Ok(video) => {
                job.file(&video);
                job.done.store(1000, Ordering::Relaxed);
                tell(Some((job.folder.clone(), video.clone())));
                job.set(Stage::Made(video));
                job.let_parts_go();
            }
            Err(Stop::Quitting) => job.set(Stage::Not),
            Err(Stop::GivesWay) => {
                job.done.store(0, Ordering::Relaxed);
                job.set(Stage::Waiting);
                again = true;
            }
            Err(Stop::Failed(why)) => {
                let _ = std::fs::remove_file(job.folder.join(HALF));
                tracing::warn!(why, "quick record: the video couldn't be made");
                job.set(Stage::Failed(why));
            }
        }
        let mut q = queue();
        q.now = None;
        if again {
            q.waiting.push_back(job);
        } else {
            job.asked.store(false, Ordering::Relaxed);
        }
    }
}

/// Lightair is quitting: what's being made stops, and is made after the next start.
pub fn settle() {
    queue().quitting = true;
    QUEUE.1.notify_all();
    let began = Instant::now();
    while queue().running && began.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// After a start: makes what wasn't made and lets go of what was to go. Whose turn is over: the
/// folders to forget.
pub fn carry_on(pending: &[PathBuf]) -> Vec<Arc<Job>> {
    let mut out = Vec::new();
    for folder in pending {
        let Some(job) = Job::of(folder, None).filter(|j| j.has_parts()) else { continue };
        job.left();
        if job.video().is_none() {
            // (a video that ends Lightair each time it's made isn't tried for ever)
            let tries = Mark::change(folder, |m| m.tries += 1).map_or(1, |m| m.tries);
            if tries > TRIES {
                continue;
            }
            job.make();
        }
        out.push(job);
    }
    out
}

#[cfg(test)]
mod tests;
