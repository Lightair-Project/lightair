//! A raw recording's video (docs/plans/raw-recording.md): every source on air whose picture
//! changes on its own recorded to a file of its own, picture only, at its own size, as fragmented
//! MP4 (a recording that stops abruptly keeps what was written), from when it first shows
//! (`lightair_store::raw_timeline` says which and when). On macOS and Windows.
//!
//! - **Screens and cameras**: their frames as the compositor captures them
//!   (`crate::bridge::publish_capture`), with no effects: a camera's background blur or removal
//!   is kept beside the file instead ([`background_of`], in `take.json`), so the Editor can change
//!   or turn it off.
//! - **Everything else** (browser sources and widgets, media, avatars, phone cameras, timers,
//!   video feeds, guests…): drawn by the compositor alone, at its own picture's size, as on air
//!   (its effects in it), into a feed of the take's (`crate::program::SceneTarget::sheet`). Kept
//!   see-through on macOS (HEVC with an alpha layer), so an overlay stays an overlay in the
//!   Editor, and side by side in one video ([`sheets`]): a Mac's encoder drops frames with a file
//!   for each of several, not with one of them all. Each has a `.slot` file of its own that reads
//!   as a video of it alone (`lightair_render::slots`). A guest's, a phone camera's and a DSLR's
//!   pictures are opaque, each recorded to a file of its own.
//!
//! The sound is only in its own files (the mixer strips whose raw REC is lit, and the master),
//! started beside this.

use std::path::{Path, PathBuf};

use lightair_model::{Id, Source};

mod sheets;

/// The background effect a camera source has in the Studio, as `take.json` keeps it: the
/// effect's own settings ([`lightair_render::cam_background::Look`], the last switched on, as the
/// Studio draws it), so the Editor draws the take's camera as it was. Only the background is
/// kept; the camera's other effects stay out of the take. macOS's own camera effect is in the
/// camera's picture already, so it's recorded with it and nothing is kept.
pub fn background_of(source: &Source) -> Option<serde_json::Value> {
    serde_json::to_value(lightair_render::cam_background::look(source)?).ok()
}

/// A camera's picture effects other than its background and Face blur (kept with when it changed), as they are (kind, on, settings), for
/// a take's `take.json`: the Editor draws those it shares with Live as the same effects.
pub fn effects_of(source: &Source) -> serde_json::Value {
    let list: Vec<serde_json::Value> = source
        .effects
        .iter()
        .filter(|e| e.kind != lightair_render::face_blur::KIND)
        .filter(|e| !e.kind.starts_with("audio.") && !lightair_render::cam_background::KINDS.contains(&e.kind.as_str()))
        .map(|e| {
            let mut settings = e.settings.clone();
            lightair_model::secrets::clean_effect(&mut settings);
            serde_json::json!({"kind": e.kind, "on": e.enabled, "settings": settings})
        })
        .collect();
    serde_json::Value::Array(list)
}

/// One recorded file.
#[derive(Debug, Clone)]
pub struct Track {
    /// "Screen", "Camera", "Camera 2", else the object's name.
    pub name: String,
    /// A screen: what it is, apart from its name.
    pub screen: bool,
    /// What it is, as `take.json` says: "screen", "camera", "guest" (a remote guest as on air)
    /// or "video" (anything else).
    pub kind: &'static str,
    pub source: Id,
    /// Its source's kind.
    pub source_kind: String,
    pub file: PathBuf,
    pub width: u32,
    pub height: u32,
    /// The rate it's recorded at (numerator, denominator).
    pub fps: (u32, u32),
    /// When its file started, on the take's clock (ms).
    pub start_ms: u64,
    /// Keeps its transparency.
    pub alpha: bool,
    /// Its feed (its recording's key).
    pub key: Id,
    /// When it lost its place in the video it shared, on the take's clock (it had stopped
    /// showing; it has another track if it came back).
    pub until_ms: Option<u64>,
    /// Its place in a video it shares: `file` is then its `.slot` file.
    pub shared: Option<Shared>,
    /// A screen's or a camera's size as captured (its file's may be smaller).
    pub captured: Option<(u32, u32)>,
}

/// A track's place in a video shared with others.
#[derive(Debug, Clone)]
pub struct Shared {
    /// The video and its size.
    pub sheet: PathBuf,
    pub sheet_size: (u32, u32),
    /// Its box: left, top, width, height.
    pub at: [u32; 4],
    /// It was there from the video's start.
    pub first: bool,
}

impl Track {
    /// When its file's first picture was written, while it records.
    pub fn began(&self) -> Option<std::time::Instant> {
        use crate::outputs::{OutputKey, OutputState, runtime};
        if self.shared.as_ref().is_some_and(|s| !s.first) {
            return None;
        }
        match runtime().get(OutputKey::Recording(self.key)).state {
            OutputState::Active { since } => Some(since),
            _ => None,
        }
    }

    /// Writes its `.slot` file, when it shares a video, which began at `sheet_ms` on the take's
    /// clock.
    pub fn write_slot(&self, sheet_ms: u64) -> std::io::Result<()> {
        let Some(s) = &self.shared else { return Ok(()) };
        lightair_render::slots::Slot {
            sheet: s.sheet.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            sheet_size: s.sheet_size,
            at: s.at,
            from_ms: if s.first { 0 } else { self.start_ms.saturating_sub(sheet_ms) },
            to_ms: self.until_ms.map(|t| t.saturating_sub(sheet_ms)),
        }
        .write(&self.file)
    }
}

/// A source to record, with its object's name and its picture's size (`None`: not drawn yet).
#[derive(Debug, Clone)]
pub struct Want {
    pub source: Source,
    pub name: String,
    pub size: Option<(u32, u32)>,
}

/// A take's per-source recordings, let go once they've all stopped.
#[derive(Debug)]
pub struct StudioTake {
    pub tracks: Vec<Track>,
    /// Each track's feed (its recording's key).
    keys: Vec<Id>,
    /// The feeds drawn by the compositor (sources apart from the show).
    alone: Vec<Id>,
    sheets: Vec<sheets::Sheet>,
    folder: PathBuf,
    /// The canvas the sources are drawn in.
    canvas: Id,
    fps: (u32, u32),
    encoders: Vec<String>,
    /// What couldn't be recorded since last taken: its name, and why.
    pub failed: Vec<(String, String)>,
}

#[cfg(any(target_os = "macos", windows))]
mod feeds {
    use std::collections::HashMap;

    use lightair_model::Id;
    use parking_lot::Mutex;

    /// The take's sources and the feeds their frames go to.
    pub(super) static FEEDS: Mutex<Option<HashMap<Id, Id>>> = Mutex::new(None);
}

/// The recordings that are a take's parts, by key.
static PARTS: parking_lot::Mutex<Vec<Id>> = parking_lot::Mutex::new(Vec::new());

/// Whether recording `key` is a raw recording's part, not a finished video. Any thread.
pub fn is_part(key: Id) -> bool {
    PARTS.lock().contains(&key)
}

/// The canvas a take is recording what's on air in.
static CANVAS: parking_lot::Mutex<Option<Id>> = parking_lot::Mutex::new(None);

/// Whether a take records what `canvas` has on air: its compositor draws it all through, as for a
/// stream or a recording, whether or not a window shows it (a source runs, and hands its pictures
/// over, only while it's shown). Any thread.
pub fn records_canvas(canvas: Id) -> bool {
    *CANVAS.lock() == Some(canvas)
}

/// Whether `key`'s frames are a captured source's, for a take's own file of it.
pub(crate) fn feeds(key: Id) -> bool {
    feeds::FEEDS.lock().as_ref().is_some_and(|f| f.values().any(|k| *k == key))
}

/// A source's newest captured frame (the compositor's capture): to its take's recording, when a
/// take records it, captured at `at_ns` (`crate::clock`). Any thread.
#[cfg(any(target_os = "macos", windows))]
pub fn frame(source: Id, buffer: &crate::buffers::Buffer, at_ns: i64) {
    let key = feeds::FEEDS.lock().as_ref().and_then(|f| f.get(&source).copied());
    if let Some(key) = key {
        crate::own_outputs::frame_at(key, buffer, at_ns, Some(source));
    }
}

#[cfg(any(target_os = "macos", windows))]
fn even(v: u32) -> u32 {
    v.max(2) & !1
}

/// A captured frame's size.
#[cfg(target_os = "macos")]
fn size_of(buffer: &crate::buffers::Buffer) -> (u32, u32) {
    use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
    (CVPixelBufferGetWidth(buffer) as u32, CVPixelBufferGetHeight(buffer) as u32)
}

#[cfg(windows)]
fn size_of(buffer: &crate::buffers::Buffer) -> (u32, u32) {
    buffer.size()
}

/// How long a take waits for the first picture of a screen or camera that wasn't captured yet.
#[cfg(any(target_os = "macos", windows))]
const FIRST_PICTURE: std::time::Duration = std::time::Duration::from_millis(1_500);

#[cfg(any(target_os = "macos", windows))]
fn per_second((num, den): (u32, u32)) -> f64 {
    f64::from(num) / f64::from(den.max(1))
}

/// The largest side a source drawn alone is recorded at.
const LONGEST: u32 = 3840;

/// The most a take's video is recorded at (kbit/s).
const MOST_KBPS: u32 = 80_000;

/// What a picture of this size and rate is recorded at (kbit/s): generous, as the Editor encodes
/// again from it.
#[cfg(any(target_os = "macos", windows))]
fn kbps(size: (u32, u32), fps: (u32, u32)) -> u32 {
    let px = size.0 as u64 * size.1 as u64 * fps.0 as u64 / fps.1.max(1) as u64;
    (px / 40_000).clamp(6_000, MOST_KBPS as u64) as u32
}

/// How many pictures a second `source` can have, when that's known: a page's rate, a film's; none for
/// what only changes when it's edited. (An effect may move by itself.)
#[cfg(any(target_os = "macos", windows))]
fn rate_of(source: &Source) -> Option<f64> {
    use lightair_engine::templates;
    if source.effects.iter().any(|e| e.enabled && !e.kind.starts_with("audio.")) {
        return None;
    }
    match source.kind.as_str() {
        crate::web::KIND => Some(source.settings["fps"].as_f64().unwrap_or(30.0)),
        templates::TEXT | templates::COLOUR | templates::TIMER => Some(0.0),
        templates::IMAGE => {
            let file = source.settings["file"].as_str().unwrap_or("").to_ascii_lowercase();
            (!file.ends_with(".gif") && !file.ends_with(".webp")).then_some(0.0)
        }
        _ => crate::frames::rate(source.id),
    }
}

/// A sheet as the compositor draws it.
#[cfg(any(target_os = "macos", windows))]
fn drawn_as(s: &sheets::Sheet) -> crate::program::Sheet {
    crate::program::Sheet { size: s.size, places: s.places.iter().map(|p| (p.source, p.at)).collect() }
}

/// What a source's file is, for `take.json`.
fn kind_of(source: &Source) -> &'static str {
    match source.kind.as_str() {
        lightair_model::kinds::SCREEN => "screen",
        lightair_model::kinds::CAMERA | crate::phone_camera::KIND | crate::dslr::KIND => "camera",
        crate::guests::KIND => "guest",
        _ => "video",
    }
}

/// `name` as a file name: lower case, words joined by dashes, nothing a file system minds.
fn file_stem(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "picture".into() } else { out.chars().take(60).collect() }
}

impl StudioTake {
    /// A take recording into `folder`, its sources drawn in `canvas`: cameras and pictures at
    /// `fps` (the canvas's), a screen at its own rate when it has one (its Capture › Raw take;
    /// its capture already runs at it), else at `fps`. Nothing is recorded until sources are
    /// added.
    pub fn new(folder: &Path, canvas: Id, fps: (u32, u32), encoders: &[String]) -> StudioTake {
        *CANVAS.lock() = Some(canvas);
        #[cfg(any(target_os = "macos", windows))]
        crate::take_views::start(canvas);
        StudioTake {
            tracks: Vec::new(),
            keys: Vec::new(),
            alone: Vec::new(),
            sheets: Vec::new(),
            folder: folder.to_path_buf(),
            canvas,
            fps,
            encoders: encoders.to_vec(),
            failed: Vec::new(),
        }
    }

    /// Whether `source` has a file in this take.
    pub fn records(&self, source: Id) -> bool {
        self.tracks.iter().any(|t| t.source == source && t.until_ms.is_none())
    }

    /// The sources showing at `at_ms` (the take's clock): one that hasn't for a while may lose its
    /// place in a video it shares to one that shows.
    pub fn note(&mut self, showing: &[Id], at_ms: u64) {
        for s in &mut self.sheets {
            s.note(showing, at_ms);
        }
    }

    /// Starts a file for each of `wants` not recorded yet, from `at_ms` on the take's clock
    /// (`paused`: the take is paused now, so the new file is too): `tracks` has them after. One that
    /// can't be recorded is in `failed`; the others go on.
    pub fn add(
        &mut self,
        wants: Vec<Want>,
        at_ms: u64,
        paused: bool,
        outputs: &mut crate::outputs_host::Outputs,
    ) -> Result<(), String> {
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (wants, at_ms, paused, outputs);
            Err("Raw works on macOS and Windows only.".into())
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            std::fs::create_dir_all(&self.folder).map_err(|e| format!("its folder can't be made ({e})"))?;
            // (nothing showed the canvas until now, so its screens and cameras weren't captured: their
            // files are as large as their first pictures, a moment away)
            let bare = [lightair_model::kinds::SCREEN, lightair_model::kinds::CAMERA];
            let until = std::time::Instant::now() + FIRST_PICTURE;
            let waits = |w: &Want| {
                bare.contains(&w.source.kind.as_str()) && !self.records(w.source.id) && crate::bridge::captured(w.source.id).is_none()
            };
            while wants.iter().any(waits) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            // the see-through ones, side by side in one video
            let mut overlays: Vec<(Source, String, (u32, u32))> = Vec::new();
            for want in wants {
                let source = want.source;
                let id = source.id;
                if self.records(id) {
                    continue;
                }
                let kind = kind_of(&source);
                let captured =
                    matches!(source.kind.as_str(), lightair_model::kinds::SCREEN | lightair_model::kinds::CAMERA);
                let screen = kind == "screen";
                // its size: as captured now, else as the compositor last drew it
                let picture = if captured {
                    crate::bridge::captured(id).map(|b| size_of(&b))
                } else {
                    crate::show::picture_size(id).or(want.size)
                };
                let (w, h) = picture.filter(|(w, h)| *w > 0 && *h > 0).unwrap_or((1920, 1080));
                // (no larger than 4K on its longest side)
                let k = (LONGEST as f32 / w.max(h) as f32).min(1.0);
                let (w, h) = (even((w as f32 * k).round() as u32), even((h as f32 * k).round() as u32));
                let name = if captured {
                    let n = self.tracks.iter().filter(|t| t.kind == kind && t.source_kind == source.kind).count() + 1;
                    let word = if screen { "Screen" } else { "Camera" };
                    if n == 1 { word.to_string() } else { format!("{word} {n}") }
                } else {
                    want.name.clone()
                };
                // see-through where the compositor draws it alone, but the opaque cameras
                if cfg!(target_os = "macos") && !captured && !matches!(kind, "camera" | "guest") {
                    overlays.push((source, name, (w, h)));
                    continue;
                }
                let key = Id::new();
                let fps = match lightair_model::kinds::take_fps(&source.settings).filter(|_| screen) {
                    Some(f) => (f, 1),
                    None => self.fps,
                };
                let file = self.file_for(&name, "mp4");
                if captured {
                    crate::program::set_feed_shape(key, Some((w, h, fps.0.max(1), fps.1.max(1))));
                    feeds::FEEDS.lock().get_or_insert_with(Default::default).insert(id, key);
                } else {
                    self.draw(key, Id::new(), fps, crate::program::Sheet::of(id, (w, h)));
                }
                if let Err(e) = self.start(key, &file, kbps((w, h), fps), false, paused, outputs) {
                    self.forget(key);
                    self.failed.push((name, e));
                    continue;
                }
                self.tracks.push(Track {
                    name,
                    screen,
                    kind,
                    source: id,
                    source_kind: source.kind.clone(),
                    file,
                    width: w,
                    height: h,
                    fps,
                    start_ms: at_ms,
                    alpha: false,
                    key,
                    until_ms: None,
                    shared: None,
                    captured: captured.then_some(picture).flatten(),
                });
            }
            self.add_overlays(overlays, at_ms, paused, outputs)
        }
    }

    /// Records the see-through sources `overlays` (each with its name and size): in a place that's
    /// free in a video running, else side by side in a new one.
    #[cfg(any(target_os = "macos", windows))]
    fn add_overlays(
        &mut self,
        overlays: Vec<(Source, String, (u32, u32))>,
        at_ms: u64,
        paused: bool,
        outputs: &mut crate::outputs_host::Outputs,
    ) -> Result<(), String> {
        let mut new = Vec::new();
        for (source, name, size) in overlays {
            // (not in one kept at fewer pictures than it has)
            let suits = |s: &sheets::Sheet| s.fps == self.fps || rate_of(&source).is_some_and(|r| r <= per_second(s.fps) * 1.02);
            let took = (0..self.sheets.len())
                .filter(|i| suits(&self.sheets[*i]))
                .collect::<Vec<_>>()
                .into_iter()
                .find_map(|i| Some((i, self.sheets[i].take(source.id, size, at_ms)?)));
            let Some((i, (at, lost))) = took else {
                new.push((source, name, size));
                continue;
            };
            for t in self.tracks.iter_mut().filter(|t| t.key == self.sheets[i].key && t.until_ms.is_none()) {
                if lost.contains(&t.source) {
                    t.until_ms = Some(at_ms);
                }
            }
            let s = &self.sheets[i];
            let (key, scene, fps, drawn) = (s.key, s.scene, s.fps, drawn_as(s));
            let shared = Shared { sheet: s.file.clone(), sheet_size: s.size, at, first: false };
            self.draw(key, scene, fps, drawn);
            self.push_overlay(source, name, size, key, shared, fps, at_ms);
        }
        if new.is_empty() {
            return Ok(());
        }
        // half the canvas's pictures for those that have no more, in a video apart from the faster ones:
        // the media engine is shared with the stream and the finished video, and see-through ones this
        // large are the most it's given
        let half = (self.fps.0, self.fps.1.max(1) * 2);
        let slow = |s: &Source| per_second(half) >= 25.0 && rate_of(s).is_some_and(|r| r <= per_second(half) * 1.02);
        let (slow, fast): (Vec<_>, Vec<_>) = new.into_iter().partition(|n| slow(&n.0));
        self.start_sheets(fast, self.fps, at_ms, paused, outputs);
        self.start_sheets(slow, half, at_ms, paused, outputs);
        Ok(())
    }

    /// Starts as many videos as the overlays `new` need side by side, `fps` pictures a second.
    #[cfg(any(target_os = "macos", windows))]
    fn start_sheets(
        &mut self,
        new: Vec<(Source, String, (u32, u32))>,
        fps: (u32, u32),
        at_ms: u64,
        paused: bool,
        outputs: &mut crate::outputs_host::Outputs,
    ) {
        if new.is_empty() {
            return;
        }
        let sizes: Vec<(u32, u32)> = new.iter().map(|n| n.2).collect();
        let mut new: Vec<_> = new.into_iter().map(Some).collect();
        for (size, places) in sheets::pack(&sizes) {
            let sheet = sheets::Sheet {
                key: Id::new(),
                scene: Id::new(),
                fps,
                file: self.file_for("Overlays", "mp4"),
                size: (even(size.0), even(size.1)),
                places: places
                    .iter()
                    .filter_map(|(i, at)| {
                        Some(sheets::Place { source: new[*i].as_ref()?.0.id, at: *at, hidden_ms: None })
                    })
                    .collect(),
            };
            // (as many bits as a file for each would have)
            let bits: u32 = places.iter().map(|(_, at)| kbps((at[2], at[3]), fps)).sum();
            let (key, file, size) = (sheet.key, sheet.file.clone(), sheet.size);
            tracing::info!(
                ?size,
                overlays = places.len(),
                fps = per_second(fps),
                kbps = bits.min(MOST_KBPS),
                "raw recording: overlays side by side"
            );
            self.draw(key, sheet.scene, fps, drawn_as(&sheet));
            self.sheets.push(sheet);
            if let Err(e) = self.start(key, &file, bits.min(MOST_KBPS), true, paused, outputs) {
                self.sheets.pop();
                self.forget(key);
                self.failed.extend(places.iter().filter_map(|(i, _)| Some((new[*i].take()?.1, e.clone()))));
                continue;
            }
            for (i, at) in places {
                if let Some((source, name, own)) = new[i].take() {
                    let shared = Shared { sheet: file.clone(), sheet_size: size, at, first: true };
                    self.push_overlay(source, name, own, key, shared, fps, at_ms);
                }
            }
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    fn push_overlay(&mut self, source: Source, name: String, size: (u32, u32), key: Id, shared: Shared, fps: (u32, u32), at_ms: u64) {
        let track = Track {
            file: self.file_for(&name, lightair_render::slots::EXTENSION),
            name,
            screen: false,
            kind: kind_of(&source),
            source: source.id,
            source_kind: source.kind.clone(),
            width: size.0,
            height: size.1,
            fps,
            start_ms: at_ms,
            alpha: true,
            key,
            until_ms: None,
            shared: Some(shared),
            captured: None,
        };
        // (written again when the take ends, once its video's own start is known)
        if let Err(e) = track.write_slot(at_ms) {
            tracing::warn!(%e, "raw recording: an overlay's place couldn't be written");
        }
        self.tracks.push(track);
    }

    /// A file for `name` in the take's folder that none of its tracks has.
    #[cfg(any(target_os = "macos", windows))]
    fn file_for(&self, name: &str, ext: &str) -> PathBuf {
        let stem = file_stem(name);
        let used = |stem: &str| {
            let has = |f: &Path| f.file_stem().is_some_and(|f| f.to_string_lossy() == stem);
            self.tracks.iter().any(|t| has(&t.file)) || self.sheets.iter().any(|s| has(&s.file))
        };
        let (mut n, mut free) = (1, stem.clone());
        while used(&free) {
            n += 1;
            free = format!("{stem}-{n}");
        }
        self.folder.join(format!("{free}.{ext}"))
    }

    /// The compositor draws `sheet` for the feed `key` from now on.
    #[cfg(any(target_os = "macos", windows))]
    fn draw(&mut self, key: Id, scene: Id, fps: (u32, u32), sheet: crate::program::Sheet) {
        if !self.alone.contains(&key) {
            crate::program::set_feed_shape(key, Some((sheet.size.0, sheet.size.1, fps.0.max(1), fps.1.max(1))));
            self.alone.push(key);
        }
        let target = crate::program::SceneTarget { key, scene, canvas: self.canvas, fps, sheet: Some(sheet) };
        crate::program::add_scene_target(target);
    }

    /// Starts recording the feed `key` to `file`, picture only.
    #[cfg(any(target_os = "macos", windows))]
    fn start(
        &mut self,
        key: Id,
        file: &Path,
        kbps: u32,
        alpha: bool,
        paused: bool,
        outputs: &mut crate::outputs_host::Outputs,
    ) -> Result<(), String> {
        use crate::outputs::{Container, HEVC_ENCODERS, RecordingConfig, default_encoders, first_available};
        let mut enc = default_encoders(&self.encoders, kbps, false);
        enc.keyint_sec = 1;
        enc.alpha = alpha;
        // a Mac's media engine is shared by everything that encodes and does the least in H.264, which lost
        // pictures beside a stream or another recording: HEVC, in its faster mode (`own_outputs`)
        if cfg!(target_os = "macos")
            && feeds(key)
            && let Some(hevc) = first_available(&self.encoders, HEVC_ENCODERS)
        {
            enc.video_encoder = hevc;
        }
        let cfg = RecordingConfig {
            canvas: key,
            path: file.to_path_buf(),
            label: None,
            split_minutes: None,
            split_gb: None,
            container: Container::HybridMp4,
            encoders: enc,
            extra_mixes: Vec::new(),
            // picture only: the take's sound is its own files (the mixer's strips)
            sound: false,
        };
        PARTS.lock().push(key);
        if let Err(e) = outputs.start_recording(&cfg, Some(key)) {
            // (its failure is the take's to tell, not a recording's)
            crate::outputs::mark_idle(crate::outputs::OutputKey::Recording(key));
            PARTS.lock().retain(|k| *k != key);
            return Err(e);
        }
        if paused {
            outputs.pause_recording(true);
        }
        self.keys.push(key);
        Ok(())
    }

    /// The feed `key`, whose recording didn't start, let go.
    #[cfg(any(target_os = "macos", windows))]
    fn forget(&mut self, key: Id) {
        if let Some(f) = feeds::FEEDS.lock().as_mut() {
            f.retain(|_, k| *k != key);
        }
        if let Some(i) = self.alone.iter().position(|k| *k == key) {
            self.alone.remove(i);
            crate::program::remove_scene_target(key);
        }
        crate::program::set_feed_shape(key, None);
    }

    /// Whether every file has stopped (the take can be let go).
    pub fn finished(&self) -> bool {
        use crate::outputs::{OutputKey, runtime};
        self.keys.iter().all(|k| !runtime().get(OutputKey::Recording(*k)).state.is_running())
    }

    /// The feeds and their shapes let go.
    fn let_go(&mut self) {
        #[cfg(any(target_os = "macos", windows))]
        {
            let sources: Vec<Id> = self.tracks.iter().map(|t| t.source).collect();
            if let Some(f) = feeds::FEEDS.lock().as_mut() {
                f.retain(|source, key| !sources.contains(source) && !self.keys.contains(key));
            }
        }
        for key in self.alone.drain(..) {
            crate::program::remove_scene_target(key);
        }
        PARTS.lock().retain(|k| !self.keys.contains(k));
        for key in self.keys.drain(..) {
            crate::program::set_feed_shape(key, None);
            // (nothing of a part is left among the recordings' statuses)
            crate::outputs::mark_idle(crate::outputs::OutputKey::Recording(key));
        }
    }
}

impl Drop for StudioTake {
    fn drop(&mut self) {
        // (its parts stop with it; a video beside them goes on)
        #[cfg(any(target_os = "macos", windows))]
        crate::own_outputs::stop_recordings_of(&self.keys);
        *CANVAS.lock() = None;
        #[cfg(any(target_os = "macos", windows))]
        crate::take_views::stop();
        self.let_go();
    }
}

#[cfg(test)]
mod tests;
