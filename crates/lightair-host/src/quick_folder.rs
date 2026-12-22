//! A quick recording's folder: an ordinary raw take's, which the Library and the Editor read as they
//! read any take. Its document is a small workspace made up for it, never opened or saved: one scene
//! with the screen and, when it's on, the camera. The canvas is what's recorded, in its own pixels; a
//! window or an area with a camera is in the middle of one as large as its display.
//!
//! `take.json` and `timeline.json` are written as it begins and every few seconds after, so one that
//! stops abruptly opens. What its zooms do is worked out from its clicks when it ends, by the
//! live rules, and kept as a take keeps them (`views.bin`), marked for the canvas's Zoom lane.

use std::path::{Path, PathBuf};
use std::time::Duration;

use lightair_capture::screen::Target;
use lightair_model::{
    Canvas, Effect, Fit, Id, Layout, Object, Scene, ScreenZoomPointer, Shape, ShapeKind, Source, Workspace, kinds,
};
use lightair_render::screen_zoom;
use lightair_store::input_log::{Entry, Log, Record};
use lightair_store::raw_timeline::{TimelineRecorder, Zooms};
use lightair_store::recordings::RAW_EXT;
use lightair_store::studio_take_scene::StudioTakeScene;
use lightair_store::views::{self, Views};

use crate::quick_clock::FileClock;

/// Where the camera is on what's recorded (not on the canvas around that), and its shape.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bubble {
    /// Its box's middle, shares of the picture's width and height.
    pub middle: (f32, f32),
    /// Its height, a share of the picture's shorter side.
    pub size: f32,
    /// Its box's width to its height (1: a circle or a square).
    pub aspect: f32,
    pub shape: Option<Shape>,
    /// Shown as in a mirror.
    pub mirror: bool,
}

impl Default for Bubble {
    /// A circle at the bottom right.
    fn default() -> Self {
        Bubble {
            middle: (0.88, 0.82),
            size: 0.26,
            aspect: 1.0,
            shape: Some(Shape::new(ShapeKind::Circle)),
            mirror: true,
        }
    }
}

/// The canvas, and where the picture is on it: x, y, width and height, in its pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Laid {
    pub canvas: (u32, u32),
    pub picture: (f32, f32, f32, f32),
}

/// Where a picture of `size` (its own pixels) goes: it's the canvas, or (`around`: a display's pixels)
/// in the middle of a canvas that large, at its own size, smaller only when it doesn't fit.
pub fn laid(size: (u32, u32), around: Option<(u32, u32)>) -> Laid {
    let even = |(w, h): (u32, u32)| (w.max(2) & !1, h.max(2) & !1);
    let canvas = even(around.unwrap_or(size));
    let (cw, ch) = (canvas.0 as f32, canvas.1 as f32);
    if around.is_none() {
        return Laid { canvas, picture: (0.0, 0.0, cw, ch) };
    }
    let k = (cw / size.0.max(1) as f32).min(ch / size.1.max(1) as f32).min(1.0);
    let (w, h) = (size.0 as f32 * k, size.1 as f32 * k);
    // (on whole pixels, so one at its own size stays sharp)
    Laid { canvas, picture: (((cw - w) / 2.0).floor(), ((ch - h) / 2.0).floor(), w, h) }
}

/// What the recording is of, for its document.
pub struct Made<'a> {
    pub target: &'a Target,
    /// Its picture, in the pixels it was captured from.
    pub size: (u32, u32),
    /// The pixels of the display it's on.
    pub display: Option<(u32, u32)>,
    pub fps: u32,
    pub look: &'a ScreenZoomPointer,
    /// The camera's device, its bubble and its effects (kept beside its file, not in it).
    pub camera: Option<(String, Bubble, Vec<Effect>)>,
}

/// The recording's document, and its sources.
pub struct Document {
    pub workspace: Workspace,
    /// The screen's object and source, the camera's source.
    pub object: Id,
    pub screen: Id,
    pub camera: Option<Id>,
    /// The picture's own pixels, and its display's.
    size: (u32, u32),
    display: Option<(u32, u32)>,
}

/// A screen source's settings for `target`.
fn settings_of(target: &Target) -> serde_json::Value {
    match target {
        Target::Display(d) => serde_json::json!({"mode": kinds::DISPLAY, "display": d, "cursor": false}),
        Target::Window(w) => serde_json::json!({"mode": kinds::WINDOW, "window": w.to_string(), "cursor": false}),
        Target::App { bundle, .. } => serde_json::json!({"mode": kinds::APP, "app": bundle, "cursor": false}),
        Target::Area(a) => serde_json::json!({
            "mode": kinds::DISPLAY,
            "display": a.display,
            "area": [a.x, a.y, a.width, a.height],
            "cursor": false,
        }),
    }
}

pub fn document(m: &Made<'_>) -> Document {
    let mut ws = Workspace::new("Quick recording");
    // room around a window or an area only for a camera
    let around = m.display.filter(|_| m.camera.is_some() && !matches!(m.target, Target::Display(_)));
    let laid = laid(m.size, around);
    let (w, h) = laid.canvas;
    let canvas =
        Canvas { width: w, height: h, fps_num: m.fps, fps_den: 1, name: "Screen".into(), ..Canvas::landscape() };
    let at = canvas.id;
    ws.canvases = vec![canvas];
    let (x, y, w, h) = laid.picture;
    let mut scene = Scene::new("Quick recording");
    let source = Source::new("Screen", kinds::SCREEN, settings_of(m.target));
    let mut object = Object::new("Screen", source.id, [(at, Layout::boxed(x, y, w, h))]);
    let mut look = m.look.clone();
    look.shrink.clear();
    let mut camera = None;
    let mut over = None;
    if let Some((device, b, effects)) = &m.camera {
        let source = Source {
            effects: effects.clone(),
            ..Source::new("Camera", kinds::CAMERA, serde_json::json!({"device": device}))
        };
        let bh = b.size * w.min(h);
        let bw = bh * b.aspect;
        let layout = Layout {
            fit: Fit::Fill,
            shape: b.shape,
            flip_h: b.mirror,
            ..Layout::boxed(x + b.middle.0 * w - bw / 2.0, y + b.middle.1 * h - bh / 2.0, bw, bh)
        };
        let object = Object::new("Camera", source.id, [(at, layout)]);
        // (it stays put while the picture zooms, and gets smaller)
        look.shrink.push(object.id);
        camera = Some(source.id);
        ws.sources.insert(source.id, source.into());
        over = Some(object);
    }
    object.screen = Some(look);
    let (object_id, screen) = (object.id, source.id);
    ws.sources.insert(source.id, source.into());
    scene.objects = std::iter::once(object).chain(over).collect();
    ws.program = Some(scene.id);
    ws.scenes = vec![scene.into()];
    Document { workspace: ws, object: object_id, screen, camera, size: m.size, display: m.display }
}

/// A new folder for a recording in `parent`, named for now. The folder's own name is free.
pub fn make(parent: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    for n in 1.. {
        let name = if n == 1 { format!("Quick {stamp}.{RAW_EXT}") } else { format!("Quick {stamp} {n}.{RAW_EXT}") };
        match std::fs::create_dir(parent.join(&name)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            made => return made.map(|_| parent.join(name)),
        }
    }
    unreachable!("a free name is found")
}

/// A picture file, for `take.json`.
pub struct Video {
    pub kind: &'static str,
    pub source: Id,
    pub file: PathBuf,
    pub size: (u32, u32),
    /// Its size as it was captured, which a crop on it counts in.
    pub native: (u32, u32),
    pub fps: u32,
}

/// A sound file: "Microphone" or "Computer sound".
pub struct Heard {
    pub name: &'static str,
    pub file: PathBuf,
}

/// Writes the recording's sidecars.
pub struct Sidecars {
    folder: PathBuf,
    document: Document,
    timeline: TimelineRecorder,
    pub videos: Vec<Video>,
    pub sounds: Vec<Heard>,
    /// When it began (Unix time, ms).
    pub started_ms: i64,
}

fn name_of(file: &Path) -> Option<String> {
    file.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// Whole or not at all: it's written again and again while the recording runs.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = path.with_extension("part");
    let written = std::fs::write(&part, bytes).and_then(|_| std::fs::rename(&part, path));
    if written.is_err() {
        let _ = std::fs::remove_file(part);
    }
    written
}

impl Sidecars {
    pub fn new(folder: &Path, document: Document, videos: Vec<Video>, sounds: Vec<Heard>) -> std::io::Result<Sidecars> {
        let mut timeline = TimelineRecorder::start(&document.workspace, folder);
        timeline.zooms_on(Zooms::Canvas);
        if let Some(scene) = StudioTakeScene::of(&document.workspace, folder) {
            scene.write(folder)?;
        }
        let started_ms = chrono::Utc::now().timestamp_millis();
        Ok(Sidecars { folder: folder.to_path_buf(), document, timeline, videos, sounds, started_ms })
    }

    /// As they'd be if the recording ended now.
    pub fn save(&self, clock: &FileClock) -> std::io::Result<()> {
        let ms = (clock.length(crate::clock::now_ns() as i64) / 1_000_000) as u64;
        self.timeline.save(ms)?;
        self.write_take(ms, clock)
    }

    /// The recording has ended: all of it, for good.
    pub fn finish(self, clock: &FileClock) -> std::io::Result<u64> {
        let ms = (clock.length(crate::clock::now_ns() as i64) / 1_000_000) as u64;
        if let Err(e) = self.keep_zooms(ms) {
            let _ = std::fs::remove_file(self.folder.join(views::FILE).with_extension("part"));
            tracing::warn!(%e, "quick recording: its zooms couldn't be kept");
        }
        self.write_take(ms, clock)?;
        self.timeline.save(ms)?;
        Ok(ms)
    }

    fn write_take(&self, duration_ms: u64, clock: &FileClock) -> std::io::Result<()> {
        let ws = &self.document.workspace;
        let pauses = clock.pauses_ms();
        let video = |v: &Video| {
            let source = ws.sources.get(&v.source).filter(|_| v.kind == "camera");
            serde_json::json!({
                "name": if v.kind == "screen" { "Screen" } else { "Camera" },
                "kind": v.kind,
                "source_kind": if v.kind == "screen" { kinds::SCREEN } else { kinds::CAMERA },
                "file": name_of(&v.file),
                "input": v.source,
                "width": v.size.0,
                "height": v.size.1,
                "captured": [v.native.0, v.native.1],
                "fps": v.fps as f64,
                // (every file begins as the recording does)
                "start_ms": 0,
                "alpha": false,
                "background": source.and_then(|s| crate::studio_take::background_of(s)),
                "effects": source.map(|s| crate::studio_take::effects_of(s)),
            })
        };
        let take = serde_json::json!({
            "started_ms": self.started_ms,
            "duration_ms": duration_ms,
            // (made by itself, not from a show)
            "quick": true,
            // what was recorded and the display it was on, in their own pixels, whichever the canvas is
            "picture": [self.document.size.0, self.document.size.1],
            "display": self.document.display.map(|d| [d.0, d.1]),
            "video": self.videos.iter().map(video).collect::<Vec<_>>(),
            "audio": self.sounds.iter().filter_map(|s| name_of(&s.file)).collect::<Vec<_>>(),
            "audio_tracks": self.sounds.iter().map(|s| serde_json::json!({
                "file": name_of(&s.file),
                "name": s.name,
                "role": "track",
            })).collect::<Vec<_>>(),
            "guests": [],
            "sample_rate": crate::quick_sound::RATE,
            "input": "input.bin",
            "markers": [],
            "pauses_ms": pauses.iter().map(|p| p.0).collect::<Vec<_>>(),
            "pauses": pauses.iter().map(|(at, len)| serde_json::json!({"at_ms": at, "len_ms": len})).collect::<Vec<_>>(),
        });
        write_whole(&self.folder.join("take.json"), &serde_json::to_vec_pretty(&take).map_err(std::io::Error::other)?)
    }

    /// Works out what the screen's look makes of the clicks and keys, as Live would have zoomed, and
    /// keeps it in `views.bin` beside where the screen was.
    fn keep_zooms(&self, duration_ms: u64) -> std::io::Result<()> {
        let ws = &self.document.workspace;
        let object = ws.scenes.iter().find_map(|s| s.object(self.document.object));
        let Some(look) = object.and_then(|o| o.screen.as_ref()) else { return Ok(()) };
        let file = self.folder.join(views::FILE);
        let places = Views::read(&file)?.get(self.document.screen).map(|k| k.frames.clone()).unwrap_or_default();
        let log = Log::read(&self.folder.join("input.bin"))?;
        let on = on_screen(&log, &places);
        let zooms = screen_zoom::made(look, Some(&on), duration_ms);
        let pointer = pointer_track(&on);
        let at = |ms: f64| {
            let i = pointer.partition_point(|p| p.0 as f64 <= ms);
            i.checked_sub(1).map(|i| (pointer[i].1, pointer[i].2))
        };
        let path = screen_zoom::Path::of(&zooms, (0, duration_ms), look.zoom_motion, |_| None, at);
        // written anew: its records are in time order
        let part = file.with_extension("part");
        let mut out = views::Writer::create(&part)?;
        let mut places = places.0.into_iter().peekable();
        let step = Duration::from_nanos(1_000_000_000 / 60);
        let frames = duration_ms * 60 / 1000;
        for i in 0..=frames {
            let t = step * i as u32;
            while let Some((us, frame)) = places.next_if(|(us, _)| *us <= t.as_micros() as u64) {
                out.place(self.document.screen, Duration::from_micros(us), frame)?;
            }
            let view = path.as_ref().and_then(|p| p.at(t.as_secs_f64() * 1000.0)).unwrap_or(views::WHOLE);
            let screens = vec![views::Screen { object: self.document.object, view, pointer: None }];
            out.frame(t, &views::Frame { screens, ..Default::default() })?;
        }
        for (us, frame) in places {
            out.place(self.document.screen, Duration::from_micros(us), frame)?;
        }
        out.flush()?;
        drop(out);
        std::fs::rename(part, file)
    }
}

/// `log` with its positions as shares of the screen, wherever that was then.
fn on_screen(log: &Log, places: &views::Track<views::Rect>) -> Log {
    let on = |at: Duration, x: f32, y: f32| match places.held(at.as_micros() as u64) {
        Some(f) => ((x - f.0) / f.2.max(1.0), (y - f.1) / f.3.max(1.0)),
        None => (x, y),
    };
    let zero = Duration::ZERO;
    let mut records = vec![
        Record { at: zero, entry: Entry::Display { x: 0.0, y: 0.0 } },
        Record { at: zero, entry: Entry::DisplaySize { w: 1.0, h: 1.0 } },
    ];
    records.extend(log.records.iter().filter_map(|r| {
        let entry = match r.entry {
            Entry::Display { .. } | Entry::DisplaySize { .. } => return None,
            Entry::Move { x, y } => {
                let (x, y) = on(r.at, x, y);
                Entry::Move { x, y }
            }
            Entry::Down { button, x, y } => {
                let (x, y) = on(r.at, x, y);
                Entry::Down { button, x, y }
            }
            Entry::Up { button, x, y } => {
                let (x, y) = on(r.at, x, y);
                Entry::Up { button, x, y }
            }
            e => e,
        };
        Some(Record { at: r.at, entry })
    }));
    Log { listening: log.listening, records }
}

/// Where the pointer was (ms, shares of the screen).
fn pointer_track(log: &Log) -> Vec<(u64, f32, f32)> {
    log.records
        .iter()
        .filter_map(|r| match r.entry {
            Entry::Move { x, y } | Entry::Down { x, y, .. } => Some((r.at.as_millis() as u64, x, y)),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
