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
//!   (its effects in it), into a feed of the take's (`crate::program::SceneTarget::solo`). Kept
//!   see-through on macOS (HEVC with an alpha layer), so an overlay stays an overlay in the
//!   Editor; a guest's, a phone camera's and a DSLR's pictures are opaque and recorded so.
//!
//! The sound is only in its own files (the mixer strips whose raw REC is lit, and the master),
//! started beside this.

use std::path::{Path, PathBuf};

use lightair_model::{Id, Source};

/// The background effect a camera source has in the Studio, as `take.json` keeps it: the
/// effect's own settings ([`lightair_render::cam_background::Look`], the last switched on, as the
/// Studio draws it), so the Editor draws the take's camera as it was. Only the background is
/// kept; the camera's other effects stay out of the take. macOS's own camera effect is in the
/// camera's picture already, so it's recorded with it and nothing is kept.
pub fn background_of(source: &Source) -> Option<serde_json::Value> {
    serde_json::to_value(lightair_render::cam_background::look(source)?).ok()
}

/// A camera's picture effects other than its background, as they are (kind, on, settings), for
/// a take's `take.json`: the Editor draws those it shares with Live as the same effects.
pub fn effects_of(source: &Source) -> serde_json::Value {
    let list: Vec<serde_json::Value> = source
        .effects
        .iter()
        .filter(|e| !e.kind.starts_with("audio.") && !lightair_render::cam_background::KINDS.contains(&e.kind.as_str()))
        .map(|e| serde_json::json!({"kind": e.kind, "on": e.enabled, "settings": e.settings}))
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
}

impl Track {
    /// When its file's first picture was written, while it records.
    pub fn began(&self) -> Option<std::time::Instant> {
        use crate::outputs::{OutputKey, OutputState, runtime};
        match runtime().get(OutputKey::Recording(self.key)).state {
            OutputState::Active { since } => Some(since),
            _ => None,
        }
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
    /// The feeds drawn by the compositor (sources alone).
    alone: Vec<Id>,
    folder: PathBuf,
    /// The canvas the sources are drawn in.
    canvas: Id,
    fps: (u32, u32),
    screen_fps: Option<u32>,
    encoders: Vec<String>,
}

#[cfg(any(target_os = "macos", windows))]
mod feeds {
    use std::collections::HashMap;

    use lightair_model::Id;
    use parking_lot::Mutex;

    /// The take's sources and the feeds their frames go to.
    pub(super) static FEEDS: Mutex<Option<HashMap<Id, Id>>> = Mutex::new(None);
}

/// A source's newest captured frame (the compositor's capture): to its take's recording, when a
/// take records it. Any thread.
#[cfg(any(target_os = "macos", windows))]
pub fn frame(source: Id, buffer: &crate::buffers::Buffer) {
    let key = feeds::FEEDS.lock().as_ref().and_then(|f| f.get(&source).copied());
    if let Some(key) = key {
        crate::own_outputs::frame(key, buffer);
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

/// The largest side a source drawn alone is recorded at.
const LONGEST: u32 = 3840;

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
    /// `fps` (the canvas's), screens at `screen_fps` when it's set (Live › Screen recording
    /// options › Frame rate; their captures already run at it), else at `fps`. Nothing is
    /// recorded until sources are added.
    pub fn new(folder: &Path, canvas: Id, fps: (u32, u32), screen_fps: Option<u32>, encoders: &[String]) -> StudioTake {
        StudioTake {
            tracks: Vec::new(),
            keys: Vec::new(),
            alone: Vec::new(),
            folder: folder.to_path_buf(),
            canvas,
            fps,
            screen_fps,
            encoders: encoders.to_vec(),
        }
    }

    /// Whether `source` has a file in this take.
    pub fn records(&self, source: Id) -> bool {
        self.tracks.iter().any(|t| t.source == source)
    }

    /// Starts a file for each of `wants` not recorded yet, from `at_ms` on the take's clock
    /// (`paused`: the take is paused now, so the new file is too). The tracks started.
    pub fn add(
        &mut self,
        wants: Vec<Want>,
        at_ms: u64,
        paused: bool,
        outputs: &mut crate::outputs_host::Outputs,
    ) -> Result<Vec<Track>, String> {
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (wants, at_ms, paused, outputs);
            Err("Raw recordings are recorded on macOS and Windows only.".into())
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            use crate::outputs::{Container, RecordingConfig, default_encoders};

            std::fs::create_dir_all(&self.folder).map_err(|e| format!("Can't create the take's folder: {e}"))?;
            let mut added = Vec::new();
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
                let key = Id::new();
                let fps = match self.screen_fps.filter(|f| screen && *f > 0) {
                    Some(f) => (f, 1),
                    None => self.fps,
                };
                crate::program::set_feed_shape(key, Some((w, h, fps.0.max(1), fps.1.max(1))));
                let name = if captured {
                    let n = self.tracks.iter().filter(|t| t.kind == kind && t.source_kind == source.kind).count() + 1;
                    let word = if screen { "Screen" } else { "Camera" };
                    if n == 1 { word.to_string() } else { format!("{word} {n}") }
                } else {
                    want.name.clone()
                };
                let mut stem = file_stem(&name);
                if self.tracks.iter().any(|t| t.file.file_stem().is_some_and(|f| f.to_string_lossy() == stem)) {
                    stem = format!("{stem}-{}", self.tracks.len() + 1);
                }
                let file = self.folder.join(format!("{stem}.mp4"));
                // see-through where the compositor draws it alone, but the opaque cameras
                let alpha = cfg!(target_os = "macos") && !captured && !matches!(kind, "camera" | "guest");
                // a generous bitrate: the Editor re-encodes from these
                let kbps =
                    ((w as u64 * h as u64 * fps.0 as u64 / fps.1.max(1) as u64) / 40_000).clamp(6_000, 80_000) as u32;
                let mut enc = default_encoders(&self.encoders, kbps, false);
                enc.keyint_sec = 1;
                enc.alpha = alpha;
                let cfg = RecordingConfig {
                    canvas: key,
                    path: file.clone(),
                    label: None,
                    split_minutes: None,
                    split_gb: None,
                    container: Container::HybridMp4,
                    encoders: enc,
                    extra_mixes: Vec::new(),
                    // picture only: the take's sound is its own files (the mixer's strips)
                    sound: false,
                };
                if captured {
                    feeds::FEEDS.lock().get_or_insert_with(Default::default).insert(id, key);
                } else {
                    crate::program::add_scene_target(crate::program::SceneTarget {
                        key,
                        scene: Id::new(),
                        canvas: self.canvas,
                        fps,
                        solo: Some(crate::program::Solo { source: id, size: (w, h) }),
                    });
                    self.alone.push(key);
                }
                if let Err(e) = outputs.start_recording(&cfg, Some(key)) {
                    if added.is_empty() && self.tracks.is_empty() {
                        self.let_go();
                    }
                    return Err(e);
                }
                if paused {
                    outputs.pause_recording(true);
                }
                self.keys.push(key);
                let track = Track {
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
                    alpha,
                    key,
                };
                self.tracks.push(track.clone());
                added.push(track);
            }
            Ok(added)
        }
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
        for key in self.keys.drain(..) {
            crate::program::set_feed_shape(key, None);
        }
    }
}

impl Drop for StudioTake {
    fn drop(&mut self) {
        self.let_go();
    }
}
