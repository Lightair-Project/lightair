//! A Studio take played as it'll look once edited, for the Library's player: its scene's layers
//! where they were, the screen with its look, the automatic zooms made from its clicks and the
//! drawn pointer, and its recorded sound. Made the way "Open in Editor" makes it (`media_of`, the
//! sequence's `add_parts`, its zooms onto the zoom track) in a project of its own that's never
//! saved, and played the way the Editor plays (`SequenceRenderer`, frames made ahead on one thread
//! and shown in time with the sound on another).
//!
//! Nothing here runs at rest: the threads run while it plays, and a frame is made once for a
//! seek. The Library asks it each frame it draws (`tick`) while it plays or seeks, and draws
//! again when it's read (`when_read`).

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// The most the player shows (the Library's player is 880 pt wide).
const PREVIEW: (u32, u32) = (1280, 720);

/// A take's sequence and the renderer drawing it.
type Loaded = (Arc<Owned>, Arc<Mutex<Option<SequenceRenderer>>>);

/// What the threads hand over.
#[derive(Default)]
struct Shared {
    /// The take's sequence and its renderer, once read (on a thread: probing its files takes a
    /// moment).
    ready: Option<Loaded>,
    /// It couldn't be read.
    failed: bool,
    /// The frame shown, and its time (ms).
    picture: Option<Picture>,
    time: u64,
    /// Played to the end.
    ended: bool,
    /// Why a picture with Face blur on is hidden whole, while it is.
    hidden: Option<SharedString>,
}

pub(crate) struct TakePlayer {
    shared: Arc<Mutex<Shared>>,
    /// While it plays: set to stop its threads.
    playing: Option<Arc<AtomicBool>>,
    /// Its sound while it plays (made here: the output belongs to this thread).
    speaker: Option<speaker::Speaker>,
    /// Plays as soon as it's read.
    autoplay: bool,
    /// Where it is when it isn't playing (ms).
    at: u64,
    duration: u64,
    /// A frame being made for a seek: the Library draws until then.
    seeking_until: Option<std::time::Instant>,
    /// Answered once it's read (or couldn't be), and once the faces to blur are found.
    read: Option<futures_channel::oneshot::Receiver<()>>,
    found: Option<futures_channel::oneshot::Receiver<()>>,
    /// Set when it's closed: nothing more is looked for.
    closed: Arc<AtomicBool>,
}

impl TakePlayer {
    /// Reads `item` (a Studio take) on a thread, its looks in `looks` (the workspace keeps them
    /// under `recordings/edits`); it plays once it's read.
    pub(crate) fn open(item: Item, looks: Option<PathBuf>) -> TakePlayer {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let into = shared.clone();
        let (read_tx, read) = futures_channel::oneshot::channel();
        let (found_tx, found) = futures_channel::oneshot::channel();
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        std::thread::spawn(move || {
            let made = compose(&item, looks.as_deref()).and_then(|owned| {
                let mut r = SequenceRenderer::new_with(owned.view(), Some(PREVIEW)).ok()?;
                // macOS: the player shows what the GPU drew, with no read back
                r.set_zero_copy(true);
                let size = r.out_size();
                let first = Picture::of(r.shown(0), size);
                Some((Arc::new(owned), Arc::new(Mutex::new(Some(r))), first))
            });
            let mut s = into.lock().unwrap();
            match made {
                Some((owned, r, first)) => {
                    s.ready = Some((owned.clone(), r.clone()));
                    s.picture = first;
                    let faces = lightair_render::face_blur::wanted(owned.view());
                    if faces.iter().any(|m| !lightair_render::face_blur::studied(m)) {
                        s.hidden =
                            Some("Finding the faces to blur. The whole picture is hidden until they're found.".into());
                        drop(s);
                        let _ = read_tx.send(());
                        Self::find_faces(&into, &owned, &r, &stop);
                        let _ = found_tx.send(());
                        return;
                    }
                }
                None => s.failed = true,
            }
            drop(s);
            let _ = read_tx.send(());
        });
        TakePlayer { shared, playing: None, speaker: None, autoplay: true, at: 0, duration: 0, seeking_until: None, read: Some(read), found: Some(found), closed }
    }

    /// Finds the faces the take's Face blur hides, then shows the frame it's at again.
    fn find_faces(
        shared: &Mutex<Shared>,
        owned: &Owned,
        renderer: &Mutex<Option<SequenceRenderer>>,
        stop: &AtomicBool,
    ) {
        let found = lightair_render::face_blur::prepare(owned.view(), || !stop.load(Ordering::Relaxed));
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let t = {
            let mut s = shared.lock().unwrap();
            s.hidden = found.err().map(|e| format!("{e} Its whole picture is hidden.").into());
            s.time
        };
        let picture = renderer.lock().unwrap().as_mut().and_then(|r| {
            let size = r.out_size();
            Picture::of(r.shown(t), size)
        });
        let mut s = shared.lock().unwrap();
        if s.time == t && picture.is_some() {
            s.picture = picture;
        }
    }

    /// Answered once the faces to blur are found (asked once).
    pub(crate) fn when_found(&mut self) -> Option<futures_channel::oneshot::Receiver<()>> {
        self.found.take()
    }

    /// Why pictures are hidden whole, while they are.
    pub(crate) fn hidden(&self) -> Option<SharedString> {
        self.shared.lock().unwrap().hidden.clone()
    }

    /// Answered once it's read (or couldn't be): asked once, by whoever draws it.
    pub(crate) fn when_read(&mut self) -> Option<futures_channel::oneshot::Receiver<()>> {
        self.read.take()
    }

    /// Each frame the Library draws: starts playing once it's read, and notices the end.
    /// Whether it still changes (the Library keeps drawing while it does).
    pub(crate) fn tick(&mut self) -> bool {
        let (ready, ended) = {
            let s = self.shared.lock().unwrap();
            (s.ready.is_some(), s.ended)
        };
        if ready && self.duration == 0 {
            self.duration = self.shared.lock().unwrap().ready.as_ref().map_or(0, |(o, _)| o.seq.duration_ms());
        }
        if ready && self.autoplay {
            self.autoplay = false;
            self.play_from(0);
        }
        if ended && self.playing.is_some() {
            self.halt();
            self.at = 0;
            self.shared.lock().unwrap().ended = false;
        }
        let seeking = self.seeking_until.is_some_and(|t| std::time::Instant::now() < t);
        if !seeking {
            self.seeking_until = None;
        }
        self.playing.is_some() || seeking
    }

    pub(crate) fn failed(&self) -> bool {
        self.shared.lock().unwrap().failed
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playing.is_some()
    }

    /// Where it is (ms), and how long it is (0 until it's read).
    pub(crate) fn time(&self) -> (u64, u64) {
        let t = if self.playing.is_some() { self.shared.lock().unwrap().time } else { self.at };
        (t.min(self.duration), self.duration)
    }

    /// The frame shown, as the player draws it.
    pub(crate) fn element(&self) -> Option<AnyElement> {
        self.shared.lock().unwrap().picture.clone().map(Picture::element)
    }

    /// Plays, or pauses where it is.
    pub(crate) fn toggle(&mut self) {
        if self.playing.is_some() {
            self.at = self.shared.lock().unwrap().time;
            self.halt();
        } else if self.shared.lock().unwrap().ready.is_some() {
            let from = if self.at + 100 >= self.duration { 0 } else { self.at };
            self.play_from(from);
        } else {
            self.autoplay = !self.autoplay;
        }
    }

    /// Goes to `t` (ms): playing on from there if it was playing, else showing that frame.
    pub(crate) fn seek(&mut self, t: u64) {
        let Some((_, renderer)) = self.shared.lock().unwrap().ready.clone() else { return };
        let t = t.min(self.duration);
        if self.playing.is_some() {
            self.halt();
            self.play_from(t);
            return;
        }
        self.at = t;
        self.seeking_until = Some(std::time::Instant::now() + std::time::Duration::from_millis(500));
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let mut guard = renderer.lock().unwrap();
            let Some(r) = guard.as_mut() else { return };
            let picture = Picture::of(r.shown(t), r.out_size());
            let mut s = shared.lock().unwrap();
            s.picture = picture;
            s.time = t;
        });
    }

    /// Stops its threads and its sound.
    fn halt(&mut self) {
        if let Some(stop) = self.playing.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.speaker = None;
    }

    /// Plays from `from` (ms): frames made ahead on one thread, shown in time with the sound
    /// (else the clock) on another, as the Editor's player does.
    fn play_from(&mut self, from: u64) {
        let Some((owned, renderer)) = self.shared.lock().unwrap().ready.clone() else { return };
        self.halt();
        let stop = Arc::new(AtomicBool::new(false));
        self.playing = Some(stop.clone());
        self.speaker = speaker::Speaker::start(owned.view(), from);
        let clock = self.speaker.as_ref().map(|s| s.clock());
        let step = (1000.0 / owned.seq.fps.max(1.0)).round() as u64;
        let (made, ready) = std::sync::mpsc::sync_channel::<(u64, Option<Picture>)>(4);
        let render_stop = stop.clone();
        std::thread::spawn(move || {
            let mut guard = renderer.lock().unwrap();
            let Some(r) = guard.as_mut() else { return };
            let size = r.out_size();
            r.play_shown(from, |t, shown| {
                made.send((t, Picture::of(shown, size))).is_ok() && !render_stop.load(Ordering::Relaxed)
            });
        });
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let stopped = || stop.load(Ordering::Relaxed);
            // the clock (and the sound) start with the first frame
            let Ok(first) = ready.recv() else { return };
            if let Some(c) = &clock {
                c.start();
            }
            let start = std::time::Instant::now();
            let now = || match clock.as_ref().and_then(|c| c.heard_ms()) {
                Some(ms) => ms,
                // the sound starting: a moment's wait for it
                None if clock.is_some() && start.elapsed() < std::time::Duration::from_secs(1) => 0,
                None => start.elapsed().as_millis() as u64,
            };
            let mut shown = std::time::Instant::now();
            for (t, picture) in std::iter::once(first).chain(ready.iter()) {
                let due = t.saturating_sub(from);
                loop {
                    let n = now();
                    if n >= due || stopped() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis((due - n).min(10)));
                }
                if stopped() {
                    return;
                }
                // more than two frames late: skipped (unless nothing has been shown lately)
                if now() > due + 2 * step && shown.elapsed() < std::time::Duration::from_millis(100) {
                    continue;
                }
                shown = std::time::Instant::now();
                let mut s = shared.lock().unwrap();
                if picture.is_some() {
                    s.picture = picture;
                }
                s.time = t;
            }
            if !stopped() {
                shared.lock().unwrap().ended = true;
            }
        });
    }
}

impl Drop for TakePlayer {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        self.halt();
    }
}

/// A take opened to make one picture of it ([`crate::take_stills`]).
pub(crate) struct Still(Owned);

impl Still {
    pub(crate) fn open(item: &Item, looks: &Path) -> Option<Still> {
        let mut take = compose(item, Some(looks))?;
        // (a card is small, and a face in few blocks shows more in it: all the blur there is)
        let inside = take.compounds.iter_mut().flat_map(|c| c.sequence.tracks.iter_mut());
        for t in take.seq.tracks.iter_mut().chain(inside) {
            let effects = t.effects.iter_mut().chain(t.clips.iter_mut().flat_map(|c| c.effects.iter_mut()));
            for e in effects.filter(|e| e.kind == lightair_render::face_blur::KIND) {
                e.settings.insert("strength".into(), 1.0.into());
            }
        }
        Some(Still(take))
    }

    pub(crate) fn duration_ms(&self) -> u64 {
        self.0.seq.duration_ms()
    }

    /// Whether some of it has Face blur on.
    pub(crate) fn blurred(&self) -> bool {
        !lightair_render::face_blur::wanted(self.0.view()).is_empty()
    }

    /// Finds the faces to blur in the picture at `t`; false when some couldn't be.
    pub(crate) fn find_faces(&self, t: u64) -> bool {
        lightair_render::face_blur::prepare_at(self.0.view(), t)
    }

    /// The picture at `t`, 480 pixels wide.
    pub(crate) fn picture(&self, t: u64) -> Option<image::RgbaImage> {
        picture_of(&self.0, t, 480)
    }
}

/// The take as a project of its own: one canvas the size of its scene, its parts placed as
/// "Open in Editor" places them, its zooms on the zoom track.
fn compose(item: &Item, looks: Option<&Path>) -> Option<Owned> {
    owned(&project_of(item, looks)?)
}

/// A project's first canvas, for the threads that draw it.
fn owned(project: &Project) -> Option<Owned> {
    let v = project.seq(project.canvases.first()?.id)?;
    Some(Owned {
        media: v.media.to_vec(),
        seq: v.seq.clone(),
        compounds: v.compounds.to_vec(),
        multicams: v.multicams.to_vec(),
        variables: Vec::new(),
        values: Default::default(),
    })
}

/// A recording as a project of its own, not saved: how the Library plays it, how a quick recording's
/// video is made and what its Edit opens.
pub(crate) fn project_of(item: &Item, looks: Option<&Path>) -> Option<Project> {
    let parts = media_of(item);
    if parts.is_empty() {
        return None;
    }
    let folder = studio_take_folder(item);
    let dress = folder.as_deref().and_then(crate::quick::dress_of);
    let show = folder.as_deref().filter(|_| dress.is_some()).and_then(show_size);
    let size = show.map(|s| s.0).or_else(|| picture_size(&parts).filter(|_| folder.is_none())).unwrap_or_else(|| {
        folder
            .and_then(|f| std::fs::read(f.join("scene.json")).ok())
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| Some((v["canvas"][0].as_u64()? as u32, v["canvas"][1].as_u64()? as u32)))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or((1920, 1080))
    });
    let mut project = Project::new(&item.title, size, 60);
    let canvas = project.canvases.first()?.id;
    {
        let mut s = project.seq_mut(canvas)?;
        if let Some((_, fps)) = show {
            s.set_rate(lightair_render::timecode::Rate::of_fps(fps), true);
        }
        s.add_parts(parts, None, None, looks);
        s.absorb_take_zooms();
        if let Some(dress) = &dress {
            dress.put_on(&mut s);
        }
    }
    Some(project)
}

/// The size of a plain recording's picture.
fn picture_size(parts: &[Part]) -> Option<(u32, u32)> {
    let m = parts.iter().filter_map(|p| p.media.as_ref()).find(|m| m.width > 1 && m.height > 1)?;
    Some((m.width & !1, m.height & !1))
}

/// The size and rate the show a raw recording in `folder` is from had.
pub(super) fn show_size(folder: &Path) -> Option<((u32, u32), f64)> {
    let size = lightair_store::raw_timeline::Timeline::read(folder)?.canvas;
    // (the fastest of its files: each is recorded at the show's rate, or a screen's own)
    let take: serde_json::Value = serde_json::from_slice(&std::fs::read(folder.join("take.json")).ok()?).ok()?;
    let rates = take["video"].as_array()?.iter().filter_map(|v| v["fps"].as_f64());
    let fps = rates.fold(0.0, f64::max);
    (size.0 >= 2 && size.1 >= 2 && fps >= 1.0).then_some((size, fps))
}

/// A quick recording's project made into its video, without a window.
pub(crate) struct Film(Owned);

impl Film {
    pub(crate) fn of(project: &Project) -> Option<Film> {
        owned(project).map(Film)
    }

    pub(crate) fn duration_ms(&self) -> u64 {
        self.0.seq.duration_ms()
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.0.seq.size
    }

    pub(crate) fn fps(&self) -> f64 {
        self.0.seq.fps
    }

    /// The picture at `t`, `wide` pixels wide.
    pub(crate) fn picture(&self, t: u64, wide: u32) -> Option<image::RgbaImage> {
        picture_of(&self.0, t, wide)
    }

    /// Exports it to `out`, as the export panel would with its canvas's settings.
    pub(crate) fn export(&self, title: &str, out: &Path, step: impl FnMut(f32) -> bool) -> Result<PathBuf, String> {
        let settings = self.0.seq.export.unwrap_or_default().fixed();
        super::export::write(title, &self.0, out, &settings, (0, self.duration_ms()), None, step)
    }
}

/// The settings of a quick recording's video ([`super::export::holding`]).
pub(crate) fn film_settings(size: (u32, u32), fps: f64, sound: bool) -> lightair_render::exporter::ExportSettings {
    super::export::holding(size, fps, sound)
}

fn picture_of(owned: &Owned, t: u64, wide: u32) -> Option<image::RgbaImage> {
    let (w, h) = owned.seq.size;
    let size = (wide, ((wide as f32 * h as f32 / w.max(1) as f32).round() as u32).max(2) & !1);
    let mut r = SequenceRenderer::new_with(owned.view(), Some(size)).ok()?;
    r.set_frame_source(super::compositions::source());
    let mut px = r.frame(t);
    let out = r.out_size();
    px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    image::RgbaImage::from_raw(out.0, out.1, px)
}
