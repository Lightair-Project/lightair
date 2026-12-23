//! The studio: document + persistence + engine, as one GPUI model.
//!
//! Every change in the app goes through [`Studio::execute`]: the command is validated and
//! applied to the document, appended to the workspace journal, and the resulting diff is sent to
//! the engine thread for reconciliation (docs/03-architecture.md, "Document flow").

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::{Context, SharedString};
use lightair_host::outputs::{
    ClipsConfig, Container, OutputKey, OutputState, RecordingConfig, StreamConfig, default_encoders, runtime,
};
use lightair_host::{Engine, Stats};
use lightair_model::{Command, CommandError, Document, Id, Workspace, diff};
use lightair_store::Package;
use lightair_store::recordings::{self, File as ItemFile, Index, Item, Kind, Marker};

mod recording;

/// A recording on its way into the Library (docs/plans/screen-studio.md, "Library"). Its entry
/// is written when it starts (so a crash still leaves it findable) and again when it finishes.
struct Pending {
    workspace: PathBuf,
    item: Item,
    /// The canvases recorded, with the canvas name that tells their files apart.
    canvases: Vec<(Id, Option<String>)>,
    stopped: bool,
    /// Multitrack files still being written.
    multitrack: bool,
    thumbnail_due: Option<std::time::Instant>,
    /// The chat and the program's level noted each second, and the markers, for the Editor's
    /// Highlights (`moments_log`).
    moments: Option<crate::moments_log::MomentsRecorder>,
    /// Raw: its parts are kept too, and its files join their Library entry (`StudioTakeRun::item`).
    raw: bool,
    /// The canvases whose video stopped by itself (said once each).
    failed: Vec<Id>,
    /// When each canvas's first picture is from.
    began: HashMap<Id, std::time::Instant>,
}

impl Pending {
    /// Its finished videos' files, as its Library entry with their parts lists them.
    fn videos(&self) -> Vec<ItemFile> {
        self.item
            .files
            .iter()
            .filter(|f| crate::moments_log::is_video(&f.path))
            .map(|f| ItemFile { program: true, ..f.clone() })
            .collect()
    }
}

/// A status-line notice that's a warning or an error (a glyph, and for a stopped recording a
/// "Show file" link). Shown while `issue` still says `text`.
#[derive(Clone)]
pub struct Notice {
    pub text: SharedString,
    pub error: bool,
    pub file: Option<std::path::PathBuf>,
}

/// What's left to write of a Raw recording once its sound files are finished.
struct TakeEnd {
    workspace: Arc<Workspace>,
    /// The finished videos beside it, as it stopped.
    videos: Vec<serde_json::Value>,
    /// What the person is to know of it.
    trouble: Option<String>,
}

/// A recording's parts being kept (docs/plans/raw-recording.md): their folder, the Library entry,
/// and what's logged beside them.
struct StudioTakeRun {
    /// Since when its parts keep fewer pictures than they could (the media engine is full), and whether
    /// the person was told.
    fewer: (Option<std::time::Instant>, bool),
    workspace: Option<PathBuf>,
    folder: PathBuf,
    item: Item,
    started: std::time::Instant,
    recorder: Option<lightair_platform::input::Recorder>,
    /// When that began.
    recorder_began: std::time::Instant,
    log: Option<lightair_store::input_log::Writer>,
    /// What its screens showed, frame by frame (`views.bin`), and where the program's frames go on
    /// its clock.
    views: Option<lightair_store::views::Writer>,
    #[cfg(any(target_os = "macos", windows))]
    keeper: lightair_host::take_views::Keeper,
    /// Where the pointer rested between its moves, for the input log.
    rests: lightair_store::input_log::Rests,
    /// Its clock starts with its files' first picture: found once one has it. What's kept by that clock
    /// is written from then on.
    clocked: bool,
    /// When its timeline was last written.
    timeline_saved: std::time::Instant,
    tracks: Vec<lightair_host::studio_take::Track>,
    /// Its track files, and whose sound each is (the mixer track's name).
    /// Its sound files: each with whose sound it is and what that is ("track", "bus", "mix",
    /// "master").
    audio: Vec<(PathBuf, String, &'static str, Option<serde_json::Value>)>,
    stopping: bool,
    thumbnail_due: Option<std::time::Instant>,
    /// Its pauses, from `started`: (from, to), `to` open while paused. The files leave them
    /// out, so the input log does too.
    pauses: Vec<(std::time::Duration, Option<std::time::Duration>)>,
    /// How the recorded screen zoomed live when the take began (its object's look on air; `None`:
    /// it didn't), so the take's zooms are made the same way.
    zoom: Option<lightair_model::ScreenZoomPointer>,
    /// Its videos' size so far (read on the studio's tick).
    bytes: u64,
    /// What was on air and when (`timeline.json`), followed with every change to the document.
    timeline: Option<lightair_store::raw_timeline::TimelineRecorder>,
    /// The privacy cuts during it, and the slates sent (`privacy.json`): its files keep the real
    /// picture all through them.
    cuts: Option<lightair_store::privacy_cuts::CutsRecorder>,
    /// The chat's last event before it began: the take keeps what comes after (`events.json`).
    chat_from: u64,
    /// Face blur on each source whose file has the picture without it (a screen, a camera, a
    /// guest's own recording), as it was from each moment it changed (the files' clock).
    blurs: std::collections::HashMap<Id, Vec<(u64, serde_json::Value)>>,
    /// Web pages recorded that have handed no picture over yet, since when they've been looked
    /// at, and whether that was said.
    blank: std::collections::HashMap<Id, (std::time::Instant, bool)>,
    /// The widgets shown so far, by source: the widget (its id in the widget server) kept as data
    /// (`lightair_widgets::take`), or `None` where its picture is recorded.
    widgets: std::collections::HashMap<Id, Option<String>>,
    /// The parts that stopped by themselves (their file, their source), said once each.
    failed: Vec<(Id, Id)>,
}

/// `source`'s Face blur as it is now, for a take to keep: on or off, and its settings.
fn face_blur_of(source: &lightair_model::Source) -> serde_json::Value {
    let on = source.effects.iter().rev().filter(|e| e.kind == lightair_render::face_blur::KIND).max_by_key(|e| e.enabled);
    match on {
        Some(e) => serde_json::json!({"on": e.enabled, "settings": e.settings}),
        None => serde_json::json!({"on": false}),
    }
}

impl StudioTakeRun {
    /// How Face blur was on `source` (a guest's key, a source's id), when it ever was on.
    fn blurs_json(&self, source: &str) -> Option<Vec<serde_json::Value>> {
        let all = self.blurs.iter().find(|(id, _)| id.to_string() == source)?.1;
        all.iter().any(|(_, e)| e["on"] == true).then(|| {
            all.iter()
                .map(|(at, e)| serde_json::json!({"at_ms": at, "on": e["on"], "settings": e["settings"]}))
                .collect()
        })
    }

    /// The web pages recorded that have drawn nothing for a while: asked to paint again, then the
    /// names of those that still haven't (each said once).
    fn blank_pages(&mut self) -> Vec<String> {
        #[cfg(any(target_os = "macos", windows))]
        {
            let mut out = Vec::new();
            let pages = self.tracks.iter().filter(|t| t.source_kind == lightair_host::web::KIND && t.until_ms.is_none());
            for t in pages {
                let feed = lightair_host::web::feed(&t.source.to_string());
                // (none: not open; one with a picture, however see-through, has drawn)
                if feed.as_ref().is_some_and(|f| f.frame().is_some()) {
                    self.blank.remove(&t.source);
                    continue;
                }
                let (since, said) = self.blank.entry(t.source).or_insert((std::time::Instant::now(), false));
                if since.elapsed() < std::time::Duration::from_secs(4) || *said {
                    if let Some(f) = feed {
                        f.again();
                    }
                    continue;
                }
                *said = true;
                out.push(t.name.clone());
            }
            out
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        Vec::new()
    }

    /// Keeps Face blur on the take's sources as it is in `workspace` at `at_ms`, where it changed.
    fn note_blurs(&mut self, workspace: &Workspace, at_ms: u64) {
        let bare = [lightair_model::kinds::SCREEN, lightair_model::kinds::CAMERA];
        let tracks = self.tracks.iter().filter(|k| bare.contains(&k.source_kind.as_str())).map(|k| k.source);
        // (a guest's own recording comes whether they were on air or not)
        let guests = workspace.sources.values().filter(|s| s.kind == lightair_host::guests::KIND).map(|s| s.id);
        for id in tracks.chain(guests) {
            let Some(source) = workspace.sources.get(&id) else { continue };
            let now = face_blur_of(source);
            let was = self.blurs.entry(id).or_default();
            if was.last().is_none_or(|(_, v)| *v != now) {
                was.push((if was.is_empty() { 0 } else { at_ms }, now));
            }
        }
    }

    /// Widget `source` is recorded as its picture from now, and why.
    fn kept_as_picture(&mut self, source: Id, name: String, why: String) {
        if let Some(cuts) = &mut self.cuts {
            cuts.kept_as_picture(source, name.clone(), why.clone());
        }
        if let Some(timeline) = &mut self.timeline {
            timeline.kept_as_picture(source, name, why);
        }
    }

    /// What `take.json` says: its files, whose each is and when each starts, `duration_ms` in all;
    /// `videos` beside it ([`Self::videos_json`]); when its sound files began and their rate, once
    /// known.
    fn sidecar(
        &self,
        workspace: &Workspace,
        videos: &[serde_json::Value],
        duration_ms: u64,
        sound: Option<(u64, u32)>,
    ) -> serde_json::Value {
        // its remote guests (their own recordings arrive in guests/<key>/ after the show): who,
        // and their colour (their strip's, else their badge's); their strip's sound as heard on
        // the call is marked theirs
        let guests = show_guests(workspace);
        let guest_of = |name: &str| guest_strip(workspace, &guests, name);
        // (read after the last `keep_views`, which finds them)
        #[cfg(any(target_os = "macos", windows))]
        let stalls = self.keeper.stalls_doc(|at| {
            let began = lightair_host::clock::ns_of(self.started);
            let at = std::time::Duration::from_nanos((at - began).max(0) as u64);
            self.file_time(at).map(|t| t.as_millis() as u64)
        });
        #[cfg(not(any(target_os = "macos", windows)))]
        let stalls = serde_json::Value::Null;
        serde_json::json!({
            "started_ms": self.item.started_ms,
            "duration_ms": duration_ms,
            // the finished videos beside it
            "program": videos,
            "video": self.tracks.iter().map(|k| {
                // a camera captured as it is: its effects kept beside its file, not in it
                let bare_camera = k.source_kind == lightair_model::kinds::CAMERA;
                serde_json::json!({
                "name": k.name,
                // screen, camera, guest (a remote guest as on air) or video (anything else)
                "kind": k.kind,
                "source_kind": k.source_kind,
                "file": k.file.file_name().map(|n| n.to_string_lossy().into_owned()),
                "input": k.source,
                "width": k.width,
                "height": k.height,
                // its size as it was captured, which its object's crop counts in
                "captured": k.captured,
                // a screen with the system's pointer in its picture (no look on it drew one)
                "pointer": (k.screen && pointer_in_picture(workspace, k.source)).then_some(true),
                // the rate it was recorded at (a screen's may be above the canvas's)
                "fps": k.fps.0 as f64 / k.fps.1.max(1) as f64,
                // when its file started (it first showed), on the take's clock
                "start_ms": k.start_ms,
                // when it lost its place in the video it shared (`file` is then its `.slot`)
                "until_ms": k.until_ms,
                // a web page that never drew: nothing in its picture
                "blank": self.blank.get(&k.source).is_some_and(|b| b.1).then_some(true),
                // see-through where nothing of it covers the picture
                "alpha": k.alpha,
                // a remote guest's key, to tell their own recording's files apart
                "guest": (k.kind == "guest").then(|| k.source.to_string()),
                // the camera's background blur or removal, kept beside its file (not baked), unless
                // its Background › Raw take is off
                "background": workspace
                    .sources
                    .get(&k.source)
                    .filter(|s| bare_camera && lightair_model::kinds::take_background(&s.settings))
                    .and_then(|s| lightair_host::studio_take::background_of(s)),
                // the camera's other picture effects as they were live (not baked), for the
                // Editor to draw as the same effects
                // Face blur, which isn't in its file: on or off, with its settings, from each moment
                // it changed (the take's clock)
                "face_blur": (k.kind != "guest").then(|| self.blurs_json(&k.source.to_string())).flatten(),
                "effects": if bare_camera {
                    workspace.sources.get(&k.source).map(|s| lightair_host::studio_take::effects_of(s))
                } else {
                    None
                },
            })}).collect::<Vec<_>>(),
            // the tracks' files: what plays (buses, mixes and the master are kept beside, not played)
            "audio": self.audio.iter().filter(|(_, _, role, _)| *role == "track").filter_map(|(f, _, _, _)| f.file_name().map(|n| n.to_string_lossy().into_owned())).collect::<Vec<_>>(),
            // whose sound each file is, what that is, and an unbaked file's strip settings
            "audio_tracks": self.audio.iter().map(|(f, name, role, strip)| serde_json::json!({
                "file": f.file_name().map(|n| n.to_string_lossy().into_owned()),
                "name": name,
                "role": role,
                "strip": strip,
                "guest": if *role == "track" { guest_of(name) } else { None },
            })).collect::<Vec<_>>(),
            "guests": guests.iter().map(|(key, name, colour)| serde_json::json!({
                "key": key,
                "name": name,
                "colour": colour,
                // (on their picture on air; their own recording comes without it)
                "face_blur": self.blurs_json(key),
            })).collect::<Vec<_>>(),
            // when the sound files begin: on Lightair's clock, and on the take's
            "audio_start_ns": sound.map(|s| s.0),
            "audio_start_ms": sound.map(|s| (s.0 as i64 - lightair_host::clock::ns_of(self.started)) as f64 / 1e6),
            "sample_rate": sound.map(|s| s.1),
            "input": "input.bin",
            "markers": self.item.markers,
            // where it was paused, on the files' clock (each a cut in the files)
            "pauses_ms": self.pauses.iter().map(|&(a, _)| (a - self.paused_before(a)).as_millis() as u64).collect::<Vec<_>>(),
            // and how long each was (guests' own recordings run through them)
            "pauses": self.pauses.iter().map(|&(a, b)| serde_json::json!({
                "at_ms": (a - self.paused_before(a)).as_millis() as u64,
                "len_ms": b.map_or(0, |b| b.saturating_sub(a).as_millis() as u64),
            })).collect::<Vec<_>>(),
            // where every file missed pictures at once, for how long, and what stood still
            "stalls": stalls,
        })
    }

    /// Its timeline and `take.json` as they are so far, written (the second under another name:
    /// [`recordings::UNFINISHED`]).
    fn save_so_far(&mut self, workspace: &Workspace, videos: &[serde_json::Value]) {
        self.timeline_saved = std::time::Instant::now();
        let at = self.elapsed().as_millis() as u64;
        if let Some(Err(e)) = self.timeline.as_ref().map(|t| t.save(at)) {
            tracing::warn!(%e, "raw recording: its timeline couldn't be written yet");
        }
        if let Err(e) = write_json(&self.folder.join(recordings::UNFINISHED), &self.sidecar(workspace, videos, at, None)) {
            tracing::warn!(%e, "raw recording: what it's made of couldn't be written yet");
        }
    }

    /// The finished videos beside it, for `take.json`: each file, its canvas (with several), and when
    /// its first picture is from on the take's clock (ms; a file that goes on from another has none).
    fn videos_json(&self, pending: Option<&Pending>) -> Vec<serde_json::Value> {
        let Some(p) = pending.filter(|p| p.raw) else { return Vec::new() };
        let start_ns = lightair_host::clock::ns_of(self.started);
        let mut begun = Vec::new();
        p.videos()
            .iter()
            .map(|f| {
                let canvas = p.canvases.iter().find(|(_, label)| *label == f.canvas).map(|(c, _)| *c);
                let first = canvas.filter(|c| !begun.contains(c));
                begun.extend(first);
                let began = first.and_then(|c| p.began.get(&c));
                serde_json::json!({
                    "file": f.path.file_name().map(|n| n.to_string_lossy().into_owned()),
                    "canvas": f.canvas.as_deref().map(lightair_model::secrets::name),
                    "start_ms": began.map(|b| (lightair_host::clock::ns_of(*b) - start_ns) as f64 / 1e6),
                })
            })
            .collect()
    }

    fn paused(&self) -> bool {
        self.pauses.last().is_some_and(|p| p.1.is_none())
    }

    /// Time paused before `at` (from `started`), the open pause counting up to `at`.
    fn paused_before(&self, at: std::time::Duration) -> std::time::Duration {
        self.pauses.iter().map(|&(a, b)| b.unwrap_or(at).min(at).saturating_sub(a)).sum()
    }

    /// Each file's own start, on the take's clock (encoders come up one after another).
    fn settle_starts(&mut self) {
        if !self.clocked
            && let Some(first) = self.tracks.iter().filter_map(|t| t.began()).min()
        {
            (self.started, self.clocked) = (first, true);
        }
        for k in &mut self.tracks {
            if let Some(at) = k.began()
                && let Some(late) = at.checked_duration_since(self.started)
            {
                let paused: std::time::Duration =
                    self.pauses.iter().map(|&(a, b)| b.unwrap_or(late).min(late).saturating_sub(a)).sum();
                k.start_ms = Self::whole_ms(late - paused).as_millis() as u64;
            }
        }
    }

    /// Its pauses as its files leave them out: where on their clock, and how long.
    fn file_pauses(&self) -> Vec<lightair_widgets::take::Pause> {
        self.pauses
            .iter()
            .map(|&(a, b)| lightair_widgets::take::Pause {
                at_ms: (a - self.paused_before(a)).as_millis() as u64,
                len_ms: b.map_or(0, |b| b.saturating_sub(a).as_millis() as u64),
            })
            .collect()
    }

    /// How long it has recorded: the time since it started, less its pauses.
    fn elapsed(&self) -> std::time::Duration {
        let now = self.started.elapsed();
        now - self.paused_before(now)
    }

    /// An input sample's time in the files, or `None` when it fell in a pause.
    fn file_time(&self, at: std::time::Duration) -> Option<std::time::Duration> {
        if self.pauses.iter().any(|&(a, b)| at >= a && b.is_none_or(|b| at < b)) {
            return None;
        }
        Some(at - self.paused_before(at))
    }

    /// The take's zooms as its screen zoomed live ([`take_zooms`]), from its input log (`log`, on
    /// the files' clock) and where the Toggle zoom key had it in.
    fn zooms(
        &self,
        log: Option<&lightair_store::input_log::Log>,
        duration_ms: u64,
    ) -> Vec<lightair_render::edit::Zoom> {
        let file_ms = |at: std::time::Instant| {
            let at = at.saturating_duration_since(self.started);
            (at - self.paused_before(at)).as_millis() as u64
        };
        let followed: Vec<(u64, u64)> = lightair_host::pointer::followed_since(self.started)
            .into_iter()
            .map(|(a, b)| (file_ms(a), file_ms(b)))
            .collect();
        take_zooms(self.zoom.as_ref(), log, &followed, duration_ms)
    }

    /// A time in the files as they round it: down to the millisecond (a frame's is a hair either side
    /// of its place).
    fn whole_ms(at: std::time::Duration) -> std::time::Duration {
        std::time::Duration::from_millis((at + std::time::Duration::from_micros(100)).as_millis() as u64)
    }

    /// Writes what its screens showed by now (`all`: this moment's frames too), and where each
    /// recorded one is on the desktop.
    #[cfg(any(target_os = "macos", windows))]
    fn keep_views(&mut self, workspace: &Workspace, all: bool) {
        let began_ns = lightair_host::clock::ns_of(self.started);
        let frames = self.keeper.take(all);
        for (n, picture) in std::mem::take(&mut self.keeper.new_pictures) {
            if let Err(e) = picture.write(&self.folder, n) {
                tracing::warn!(%e, "raw recording: a pointer's picture couldn't be written");
            }
        }
        let paused = self.paused();
        let places: Vec<_> = self
            .tracks
            .iter()
            .filter(|k| k.screen && !paused)
            .filter_map(|k| {
                let source = workspace.sources.get(&k.source)?;
                Some((k.source, lightair_host::pointer::frame_of(source).unwrap_or_else(lightair_platform::input::main_display)))
            })
            .collect();
        let timed: Vec<_> = frames
            .into_iter()
            .filter_map(|(at, frame)| {
                // (one from before the take's first picture is what it began with)
                let at = std::time::Duration::from_nanos((at - began_ns).max(0) as u64);
                Some((Self::whole_ms(self.file_time(at)?), frame))
            })
            .collect();
        // (by the last of the frames, which are from a moment ago: nothing written goes back in time)
        let last = timed.last().map(|(at, _)| *at);
        let Some(w) = &mut self.views else { return };
        let mut written = Ok(());
        for (at, frame) in &timed {
            written = written.and_then(|_| w.frame(*at, frame));
        }
        for (source, frame) in places {
            written = written.and_then(|_| last.map_or(Ok(()), |at| w.place(source, at, frame)));
        }
        if let Err(e) = written.and_then(|_| w.flush()) {
            tracing::warn!(%e, "raw recording: what its screens showed couldn't be written");
            self.views = None;
        }
    }

    /// Input samples as log records, on the files' clock (paused ones dropped).
    fn records(&self, samples: Vec<lightair_platform::input::Sample>) -> Vec<lightair_store::input_log::Record> {
        // keys typed in a password field (secure input) are never written
        let secure = lightair_platform::input::secure_input();
        // (the recorder began a moment after the files did)
        let after = self.recorder_began.saturating_duration_since(self.started);
        let before = self.started.saturating_duration_since(self.recorder_began);
        samples
            .into_iter()
            .filter(|s| !(secure && matches!(s.event, lightair_platform::input::Event::KeyDown { .. } | lightair_platform::input::Event::KeyUp { .. })))
            .filter_map(|s| {
                let at = (s.at + after).saturating_sub(before);
                Some(lightair_store::input_log::Record { at: self.file_time(at)?, entry: log_entry(s.event) })
            })
            .collect()
    }
}

/// Whether screen `source`'s picture has the system's own pointer in it: no object on air draws one.
fn pointer_in_picture(ws: &Workspace, source: Id) -> bool {
    let on_air = ws.program.iter().chain(&ws.show.overlays).filter_map(|p| ws.scene(*p));
    let Some(s) = ws.sources.get(&source) else { return false };
    !on_air
        .flat_map(|scene| &scene.objects)
        .any(|o| o.source == Some(source) && lightair_host::pointer::own_pointer(o, s))
}

/// A take's zooms as its screen zooms live, by its look (`None`: it doesn't zoom):
/// off, none; on clicks, in where it was clicked (and typed, when typing zooms) from its input
/// log; always, in for all of it; toggle, in only where the key had it (`followed`, ms on the
/// take's clock), never on clicks. Each follows the pointer but the click ones.
pub fn take_zooms(
    look: Option<&lightair_model::ScreenZoomPointer>,
    log: Option<&lightair_store::input_log::Log>,
    followed: &[(u64, u64)],
    duration_ms: u64,
) -> Vec<lightair_render::edit::Zoom> {
    use lightair_model::ScreenZoomPointer as Look;
    use lightair_render::edit::{Focus, Zoom};
    let Some(look) = look else { return Vec::new() };
    let following = |start_ms: u64, end_ms: u64| Zoom {
        auto: true,
        ..Zoom::new(start_ms, end_ms, look.zoom_scale, Focus::Pointer)
    };
    let mut zooms = match look.zoom {
        Look::ZOOM_CLICKS => {
            let Some(log) = log else { return Vec::new() };
            let mut log = log.clone();
            // keys zoom in only when typing does
            if !look.zoom_typing {
                log.records.retain(|r| !matches!(r.entry, lightair_store::input_log::Entry::KeyDown { .. }));
            }
            let mut zooms = lightair_render::zoom::auto(&log, duration_ms);
            for z in &mut zooms {
                z.scale = look.zoom_scale;
            }
            zooms
        }
        Look::ZOOM_ALWAYS => vec![following(0, duration_ms)],
        Look::ZOOM_TOGGLE => followed.iter().map(|&(a, b)| following(a, b.min(duration_ms))).collect(),
        _ => Vec::new(),
    };
    zooms.retain(|z| z.end_ms > z.start_ms);
    zooms
}

/// A Studio take's look in the workspace (`looks`/<its Library item>.json, where the Editor and
/// the Library's player read it), made when it isn't there yet so they start from how the take
/// looked live: a copy of the take's own `edit.json`. A take from before takes kept one gets a
/// new look whose zooms follow its screen's scene in `ws` as it zooms now; one whose screen isn't
/// in `ws` is left as it was (zooms on its clicks).
pub fn seed_take_look(looks: &Path, item: Id, folder: &Path, duration_ms: u64, ws: &Workspace) {
    let look = looks.join(format!("{item}.json"));
    if look.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(looks);
    let own = folder.join("edit.json");
    if own.is_file() {
        let _ = std::fs::copy(&own, &look);
        return;
    }
    let take: serde_json::Value =
        std::fs::read(folder.join("take.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let screen = take["video"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["kind"] == "screen")
        .and_then(|v| serde_json::from_value::<Id>(v["input"].clone()).ok())
        .filter(|s| ws.sources.contains_key(s));
    let Some(screen) = screen else { return };
    let log = lightair_store::input_log::Log::read(&folder.join("input.bin")).ok();
    let mut edit = lightair_render::edit::Edit::new(duration_ms.max(1));
    let screen_look = lightair_host::pointer::look_for(ws, screen);
    edit.zooms = take_zooms(screen_look, log.as_ref(), &[], duration_ms);
    if let Some(l) = screen_look {
        edit.keys = l.keys;
        edit.click_sound = l.click_sound;
    }
    let _ = edit.save(&look);
}

fn log_entry(e: lightair_platform::input::Event) -> lightair_store::input_log::Entry {
    use lightair_platform::input::Event as E;
    use lightair_store::input_log::Entry;
    match e {
        E::Move { x, y } => Entry::Move { x, y },
        E::Down { button, x, y } => Entry::Down { button, x, y },
        E::Up { button, x, y } => Entry::Up { button, x, y },
        E::Scroll { dx, dy } => Entry::Scroll { dx, dy },
        E::KeyDown { code, modifiers } => Entry::KeyDown { code, modifiers },
        E::KeyUp { code, modifiers } => Entry::KeyUp { code, modifiers },
        E::Shape(s) => Entry::Shape(s as u8),
    }
}

/// A still for the Library: the program as it is now, written to `path` (by the window, which
/// has the preview).
#[derive(Debug, Clone)]
pub struct ThumbnailRequest {
    pub path: PathBuf,
}

/// What a panel (the mixer) asks the window to show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UiRequest {
    /// A strip's effect, open in the Inspector.
    OpenEffect(lightair_model::MixerStrip, Id),
    /// The effect catalog for a strip.
    AddEffect(lightair_model::MixerStrip),
}

/// Going live in order: each enabled destination starts, and the next waits until it is on air
/// (docs/11-outputs-streaming-recording.md, "Go Live review").
pub struct StartSequence {
    queue: VecDeque<Id>,
    /// The destination being started and when it began.
    current: Option<(Id, std::time::Instant)>,
    /// A destination that didn't start: the sequence waits for the user's choice.
    pub failure: Option<StartFailure>,
}

/// A destination that didn't start, for the sheet that asks what to do.
#[derive(Clone)]
pub struct StartFailure {
    pub id: Id,
    pub name: String,
    pub reason: String,
}

/// What to do about a destination that didn't start.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartChoice {
    /// Go on with the rest.
    Continue,
    /// Try this one again.
    Retry,
    /// Stop everything started so far.
    StopAll,
}

/// How long a destination may take to come up before the sequence calls it failed.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How a destination is sent: the address of its network connection (found by name now, since
/// addresses change), its address family, and its delay. Err: why it can't be (the connection is
/// gone, or the protocol can't choose).
fn stream_net(
    d: &lightair_model::Destination,
    interfaces: &[lightair_platform::net::Interface],
) -> Result<lightair_host::outputs::StreamNet, String> {
    use lightair_host::outputs::StreamProtocol;
    use lightair_model::IpFamily;
    let net = &d.options.network;
    let rtmp = matches!(StreamProtocol::of(&d.server), Some(StreamProtocol::Rtmp));
    if (net.interface.is_some() || net.ip_family != IpFamily::Auto) && !rtmp {
        return Err(format!(
            "{}: choosing a network connection or address type works for RTMP and RTMPS only.",
            d.name
        ));
    }
    let bind_ip = match &net.interface {
        None => None,
        Some(name) => {
            let family = match net.ip_family {
                IpFamily::Auto => None,
                IpFamily::V4 => Some(false),
                IpFamily::V6 => Some(true),
            };
            let address = lightair_platform::net::address_of(interfaces, name, family).ok_or_else(|| {
                format!(
                    "{}: {} isn't connected{}.",
                    d.name,
                    lightair_platform::net::interface_label(name),
                    match net.ip_family {
                        IpFamily::Auto => "",
                        IpFamily::V4 => " over IPv4",
                        IpFamily::V6 => " over IPv6",
                    }
                )
            })?;
            Some(address.to_string())
        }
    };
    Ok(lightair_host::outputs::StreamNet {
        bind_ip,
        ip_family: net.ip_family,
        delay: d.options.delay.filter(|x| x.seconds > 0).map(|x| (x.seconds, x.preserve_cutoff)),
        // a backup stream, RTMP only (its key: its own, else the main one's)
        backup: d.options.backup.as_ref().filter(|b| !b.server.trim().is_empty()).map(|b| {
            lightair_host::outputs::StreamBackup {
                server: b.server.clone(),
                key: crate::secrets::backup_key(d.id).unwrap_or_default(),
                after: std::time::Duration::from_secs(b.after_s.clamp(1, 120) as u64),
                go_back: b.go_back,
            }
        }),
        // an SRT destination that waits for players
        srt_listen: d.options.srt_listen.as_ref().map(|l| lightair_host::outputs::StreamSrtListen {
            port: l.port,
            passphrase: crate::secrets::srt_passphrase(d.id).unwrap_or_default(),
            latency_ms: l.latency_ms,
        }),
    })
}

/// Where a destination being started has got to.
#[derive(Debug, PartialEq, Eq)]
enum StartCheck {
    Waiting,
    Up,
    Failed(String),
}

/// Reads a started destination's state, `elapsed` after it began.
fn check_start(state: &OutputState, elapsed: std::time::Duration) -> StartCheck {
    match state {
        OutputState::Active { .. } => StartCheck::Up,
        OutputState::Failed(reason) => StartCheck::Failed(reason.clone()),
        OutputState::Idle => StartCheck::Failed("It stopped before it came up.".into()),
        _ if elapsed > START_TIMEOUT => StartCheck::Failed("The server didn't answer in 15 seconds.".into()),
        _ => StartCheck::Waiting,
    }
}

/// Emitted by the studio's 1 Hz tick: the frame rate and frame time were read again (the
/// performance readout redraws for it; the rest of the window doesn't).
pub struct StatsRead;

impl gpui_kit::EventEmitter<StatsRead> for Studio {}

pub struct Studio {
    /// The chat of the destinations' channels (docs/plans/live-integrations.md), read while the
    /// workspace is open.
    pub chat: lightair_live::Hub,
    /// Services read besides the destinations' chats (tips: Settings › Connections).
    pub services: Vec<lightair_live::Channel>,
    /// The widgets' server (docs/plans/live-integrations.md, 2.5): `None` if it couldn't start.
    pub widgets: Option<lightair_widgets::Widgets>,
    doc: Document,
    /// The workspace last looked at, and how many it was (`workspace_changes`).
    workspace_seen: std::cell::RefCell<(std::sync::Weak<Workspace>, u64)>,
    package: Option<Package>,
    engine: Arc<Engine>,
    /// The scene selected for editing (the program scene unless studio mode stages another).
    pub selected_scene: Option<Id>,
    pub selected_object: Option<Id>,
    /// Further selected objects (⇧-click); `selected_object` is the one the Inspector edits.
    pub also_selected: Vec<Id>,
    /// The mixer track the Inspector shows (instead of a object).
    pub selected_track: Option<Id>,
    /// Last user-visible problem, shown in the status bar.
    pub issue: Option<SharedString>,
    /// Something a panel asks the window to show (the window takes it when it sees it).
    pub ui_request: Option<UiRequest>,
    pub stats: Stats,
    /// Clips announced so far (to report each new one once).
    /// Clips saved so far by each canvas's buffer that were announced.
    clips_seen: HashMap<Id, u32>,
    /// Frames the compositor lagged since the previous stats sample (health is about now, not
    /// startup).
    pub recent_lagged: u32,
    /// The recording's disk, auto-record and write-speed watch.
    rec_watch: crate::rec_watch::RecWatch,
    /// What the status line's notice (`issue`) is, when it's a warning or an error: its text,
    /// how bad, and a file to show.
    pub notice: Option<Notice>,
    /// What the window shows of the outputs and the studio at the last tick (`ui_changed`).
    ui_seen: u64,
    /// Destinations to start again once they've stopped (a restart from the Outputs panel).
    restart: Vec<Id>,
    /// Going live one destination at a time, while it runs.
    pub sequence: Option<StartSequence>,
    /// The newest saved clip, and replays playing on the canvas (scene, object, source).
    pub last_clip: Option<PathBuf>,
    /// What the virtual camera was started on (the workspace's choice then): it restarts when
    /// the choice changes (a click, undo, another workspace).
    virtual_camera_started: Option<lightair_model::VirtualCameraSettings>,
    /// The shared stream bitrate last handed to running streams (kbps): they follow it.
    stream_kbps_seen: u32,
    /// What other apps call the virtual camera (whose extension is installed), looked up when it
    /// starts.
    pub virtual_camera_name: &'static str,
    replays: Vec<(Id, Id, Id)>,
    /// Microphone tracks' loudest peak (dBFS) for each of the last ten seconds.
    mic_history: std::collections::HashMap<Id, std::collections::VecDeque<f32>>,
    /// Imported objects whose size was guessed, waiting for their sources to report a size.
    refit: Option<(Vec<lightair_store::EstimatedObject>, std::time::Instant)>,
    /// The engine was asked which countdowns ended, and hasn't answered yet.
    timers_asked: bool,
    /// The engine was asked which replays ended, and hasn't answered yet.
    replays_asked: bool,
    /// The engine was asked the imported objects' source sizes, and hasn't answered yet.
    refit_asked: bool,
    /// The recording on its way into the Library.
    pending: Option<Pending>,
    /// The Studio studio_take being recorded.
    studio_take: Option<StudioTakeRun>,
    /// A recording the engine is starting (`Studio::settle_start`), and a Raw one whose sound files it is
    /// finishing (`Studio::settle_end`).
    starting: Option<(recording::Starting, std::sync::mpsc::Receiver<recording::Began>)>,
    ending: Option<(TakeEnd, std::sync::mpsc::Receiver<Option<lightair_host::audio_host::MultitrackReport>>)>,
    /// What's on air is noted in it again at the next tick (a widget's picture to start).
    recheck_take: bool,
    /// The studio_take just saved (workspace, item), for the window's card.
    pub last_studio_take: Option<(PathBuf, Id)>,
    /// Stills the window should studio_take for the Library.
    pub thumbnails: Vec<ThumbnailRequest>,
    /// Bumped when a workspace's recordings index changes (the Library reloads).
    pub library_version: u64,
    /// Multitrack audio files being recorded: their base name and paths.
    /// Multitrack audio being recorded: its files' base name, and each file with whose sound it is.
    multitrack_files: Option<(String, Vec<NamedFile>)>,
    /// What a new workspace starts as.
    starter: fn() -> Workspace,
}

impl Studio {
    pub fn open(engine: Arc<Engine>, dir: PathBuf, starter: fn() -> Workspace) -> Self {
        finish_cut_short(&dir);
        let (workspace, package, issue) = match lightair_store::Package::open(&dir, starter) {
            Ok(opened) => {
                let issue = (opened.recovered > 0)
                    .then(|| SharedString::from(format!("Recovered {} unsaved change(s)", opened.recovered)));
                (opened.workspace, Some(opened.package), issue)
            }
            Err(e) => {
                tracing::error!(%e, "could not open the workspace; using an unsaved one");
                (Workspace::new("Untitled"), None, Some(SharedString::from(format!("Workspace not saved: {e}"))))
            }
        };
        let selected_scene = workspace.program.or(workspace.scenes.first().map(|s| s.id));
        let chat = lightair_live::Hub::new();
        // what came before (before anything listens: it isn't new)
        lightair_live::log::start(&chat, lightair_platform::paths::data_dir().join("chat"));
        let widgets = crate::widgets::start(&chat);
        // (test copies that feed widgets themselves: this computer's keys, microphone and music
        // are left alone)
        if let Some(w) = widgets.as_ref().filter(|_| crate::secrets::hook_var("LIGHTAIR_NO_FEEDS").is_none()) {
            crate::widget_feeds::start(w.clone(), engine.clone());
        }
        // Lightair's own compositor draws the built-in widgets from the same chat and widget server
        #[cfg(any(target_os = "macos", windows))]
        if lightair_host::bridge::own() {
            // (emote pictures from the Chat panel's cache folder)
            let emotes = lightair_live::Images::new(lightair_platform::paths::data_dir().join("cache").join("emotes"));
            lightair_preview::feed_widgets(&chat, widgets.as_ref(), Some(emotes));
        }
        let stream_kbps_seen = workspace.outputs.stream_bitrate_kbps;
        let mut studio = Self {
            chat,
            services: Vec::new(),
            widgets,
            doc: Document::new(workspace),
            workspace_seen: Default::default(),
            package,
            engine,
            selected_scene,
            selected_object: None,
            also_selected: Vec::new(),
            selected_track: None,
            ui_request: None,
            issue,
            stats: Stats::default(),
            clips_seen: HashMap::new(),
            recent_lagged: 0,
            rec_watch: Default::default(),
            notice: None,
            ui_seen: 0,
            restart: Vec::new(),
            sequence: None,
            refit: None,
            timers_asked: false,
            replays_asked: false,
            refit_asked: false,
            pending: None,
            studio_take: None,
            starting: None,
            ending: None,
            recheck_take: false,
            last_studio_take: None,
            thumbnails: Vec::new(),
            library_version: 0,
            multitrack_files: None,
            mic_history: Default::default(),
            last_clip: None,
            virtual_camera_started: None,
            stream_kbps_seen,
            virtual_camera_name: VIRTUAL_CAMERA_NAMES[0],
            replays: Vec::new(),
            starter,
        };
        studio.migrate();
        // (before the scene's pages open: a widget's page is served once it's known)
        studio.sync_chat();
        studio.rebuild_engine();
        studio.sync_clips();
        studio
    }

    /// Brings an older workspace's effects up to date (saved, but not an undo step).
    fn migrate(&mut self) {
        let mut commands = lightair_model::catalog::migrate(self.doc.workspace());
        // tracks' older audio filters: the audio engine runs its own
        commands.extend(lightair_model::catalog::migrate_audio(self.doc.workspace()));
        if commands.is_empty() {
            return;
        }
        for cmd in &commands {
            if let Err(e) = self.doc.apply(cmd) {
                tracing::warn!(%e, "couldn't update an effect");
                continue;
            }
            if let Some(pkg) = &mut self.package
                && let Err(e) = pkg.record(cmd)
            {
                tracing::warn!(%e, "couldn't save the updated effects");
            }
        }
        self.doc = Document::new(self.doc.workspace().as_ref().clone());
        tracing::info!(count = commands.len(), "effects updated to the effect stack");
    }

    /// Where the workspace lives on disk (`None` for an unsaved workspace).
    pub fn workspace_dir(&self) -> Option<std::path::PathBuf> {
        self.package.as_ref().map(|p| p.dir().to_path_buf())
    }

    /// The workspace's `assets` folder (prefabs, images, video, sound), made if missing; `None`
    /// for an unsaved workspace.
    pub fn assets_dir(&self) -> Option<std::path::PathBuf> {
        let dir = self.package.as_ref()?.dir().join("assets");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    /// How many times the workspace has changed, as far as anyone has looked: each change is a
    /// new `Arc`, and the last one looked at is held weakly, so its address can't come back as a
    /// newer one's (a redraw that compared addresses could miss a change).
    pub fn workspace_changes(&self) -> u64 {
        let mut seen = self.workspace_seen.borrow_mut();
        if !std::ptr::eq(seen.0.as_ptr(), Arc::as_ptr(self.workspace())) {
            *seen = (Arc::downgrade(self.workspace()), seen.1 + 1);
        }
        seen.1
    }

    pub fn workspace(&self) -> &Arc<Workspace> {
        self.doc.workspace()
    }

    /// Applies, journals and reconciles a command. Errors are shown in the status bar.
    pub fn execute(&mut self, command: Command, cx: &mut Context<Self>) -> Result<(), CommandError> {
        let command = crate::piair::with_cohost_voice(self.workspace(), with_page_cleanup(self.workspace(), command));
        match self.doc.apply(&command) {
            Ok(change) => {
                if let Some(pkg) = &mut self.package
                    && let Err(e) = pkg.record(&command)
                {
                    self.issue = Some(format!("Couldn't save: {e}").into());
                }
                self.push(change.before, change.after);
                self.fix_selection();
                self.sync_clips();
                self.note_take();
                self.sync_chat();
                self.sync_virtual_camera();
                self.sync_stream_bitrate();
                cx.notify();
                Ok(())
            }
            Err(e) => {
                self.issue = Some(e.to_string().into());
                cx.notify();
                Err(e)
            }
        }
    }

    /// Merges an OBS scene collection into the workspace as one undo step; the report goes to
    /// the status bar (summary) and the log (details).
    pub fn import_obs(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let result = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|json| lightair_store::import_obs_collection(&json, self.workspace()).map_err(|e| e.to_string()));
        match result {
            Ok((command, report)) => {
                for (group, items) in [
                    ("converted", &report.converted),
                    ("replaced", &report.replaced),
                    ("left out (plugins)", &report.left_out),
                    ("needs attention", &report.attention),
                ] {
                    for item in items {
                        tracing::info!(target: "import", "{group}: {item}");
                    }
                }
                if self.execute(command, cx).is_ok() {
                    self.issue = Some(format!("Imported OBS scenes: {}", report.summary()).into());
                    if !report.estimated.is_empty() {
                        let mut sources: Vec<Id> = report.estimated.iter().map(|e| e.source).collect();
                        sources.dedup();
                        self.engine.post(move |s| s.reconciler.hold_sources(&sources));
                        self.refit = Some((report.estimated, std::time::Instant::now()));
                    }
                }
            }
            Err(e) => self.issue = Some(format!("Couldn't import: {e}").into()),
        }
        cx.notify();
    }

    /// Plays the newest clip full-frame on top of the live scene; it removes itself when done.
    pub fn replay_last_clip(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(scene)) = (self.last_clip.clone(), self.workspace().program) else {
            self.issue = Some("Save a clip first, then replay it.".into());
            cx.notify();
            return;
        };
        let p = self.workspace().clone();
        let source = lightair_model::Source::new(
            "Replay",
            "ffmpeg_source",
            serde_json::json!({
                "local_file": path.to_string_lossy(),
                "is_local_file": true,
                "looping": false,
                "restart_on_activate": true,
                "clear_on_media_end": true,
            }),
        );
        let layouts: Vec<(Id, lightair_model::Layout)> = p
            .canvases
            .iter()
            .map(|f| (f.id, lightair_model::Layout::boxed(0.0, 0.0, f.width as f32, f.height as f32)))
            .collect();
        let object = lightair_model::Object::new("Replay", source.id, layouts);
        let (object_id, source_id) = (object.id, source.id);
        let command = Command::Batch {
            label: "Replay clip".into(),
            commands: vec![Command::AddSource { source }, Command::AddObject { scene, object, index: None }],
        };
        if self.execute(command, cx).is_ok() {
            self.replays.push((scene, object_id, source_id));
        }
    }

    /// Removes replays whose clip has finished (called on the stats tick). Asked without
    /// waiting (as `run_timer_ends`); acted on as the answer comes.
    pub fn end_replays(&mut self, cx: &mut Context<Self>) {
        if self.replays.is_empty() || self.replays_asked {
            return;
        }
        self.replays_asked = true;
        let sources: Vec<Id> = self.replays.iter().map(|r| r.2).collect();
        let (tx, rx) = futures_channel::oneshot::channel();
        self.engine.post(move |s| {
            let ended: Vec<Id> = sources
                .into_iter()
                .filter(|id| {
                    matches!(
                        s.reconciler.media_status(*id).map(|m| m.state),
                        None | Some(lightair_host::media::MediaState::Ended | lightair_host::media::MediaState::Error)
                    )
                })
                .collect();
            let _ = tx.send(ended);
        });
        cx.spawn(async move |this, cx| {
            let ended = rx.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.replays_asked = false;
                this.replays_ended(&ended, cx);
            });
        })
        .detach();
    }

    fn replays_ended(&mut self, ended: &[Id], cx: &mut Context<Self>) {
        let finished: Vec<(Id, Id, Id)> = self.replays.iter().copied().filter(|r| ended.contains(&r.2)).collect();
        if finished.is_empty() {
            return;
        }
        self.replays.retain(|r| !finished.contains(r));
        let p = self.workspace().clone();
        let commands: Vec<Command> = finished
            .into_iter()
            .filter(|(scene, object, _)| p.scene(*scene).is_some_and(|s| s.object(*object).is_some()))
            .flat_map(|(scene, object, source)| {
                [Command::RemoveObject { scene, object }, Command::RemoveSource { source }]
            })
            .collect();
        if !commands.is_empty() {
            let _ = self.execute(Command::Batch { label: "End replay".into(), commands }, cx);
        }
    }

    /// Plays the mixer again once a plugin insert has loaded (it passes audio through until then).
    pub fn refresh_plugins(&mut self) {
        if lightair_host::plugins::changed() {
            let workspace = self.workspace().clone();
            self.engine.post(move |s| s.reconciler.refresh_audio(&workspace));
        }
        // the camera and microphone sources held back for macOS's prompt, once answered
        if lightair_host::access::changed() {
            let workspace = self.workspace().clone();
            self.engine.post(move |s| s.reconciler.access_answered(&workspace));
        }
    }

    /// Runs the end action of countdowns that just ended ("Then go to" a scene). Asked without
    /// waiting (on every tick: the engine may be busy opening a camera, and the window would
    /// freeze meanwhile); acted on as the answer comes.
    pub fn run_timer_ends(&mut self, cx: &mut Context<Self>) {
        if self.timers_asked {
            return;
        }
        self.timers_asked = true;
        let (tx, rx) = futures_channel::oneshot::channel();
        self.engine.post(move |s| {
            let _ = tx.send(s.reconciler.take_ended_timers());
        });
        cx.spawn(async move |this, cx| {
            let ended = rx.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.timers_asked = false;
                this.timers_ended(ended, cx);
            });
        })
        .detach();
    }

    fn timers_ended(&mut self, ended: Vec<Id>, cx: &mut Context<Self>) {
        for id in ended {
            let target = self
                .workspace()
                .sources
                .get(&id)
                .and_then(|i| i.settings["end_scene"].as_str().map(str::to_string))
                .and_then(|s| self.workspace().scenes.iter().find(|sc| sc.id.to_string() == s).map(|sc| sc.id));
            if let Some(scene) = target
                && self.workspace().program != Some(scene)
            {
                let _ = self.execute(Command::SetProgram { scene: Some(scene) }, cx);
            }
        }
    }

    /// Corrects imported objects whose source size was guessed, once the sources report their
    /// real size (or after a few seconds, with whatever is known). Objects changed since the
    /// import are left alone. One undo step.
    /// Asked without waiting (as `run_timer_ends`); acted on as the answer comes.
    pub fn refit_imported(&mut self, cx: &mut Context<Self>) {
        let Some((pending, _)) = &self.refit else { return };
        if self.refit_asked {
            return;
        }
        self.refit_asked = true;
        let sources: Vec<Id> = pending.iter().map(|e| e.source).collect();
        let (tx, rx) = futures_channel::oneshot::channel();
        self.engine.post(move |s| {
            let sizes = sources.iter().map(|id| s.reconciler.source_size(*id)).collect::<Vec<_>>();
            let _ = tx.send((sources, sizes));
        });
        cx.spawn(async move |this, cx| {
            let answer = rx.await;
            let _ = this.update(cx, |this, cx| {
                this.refit_asked = false;
                if let Ok((sources, sizes)) = answer {
                    this.refit_sized(&sources, sizes, cx);
                }
            });
        })
        .detach();
    }

    fn refit_sized(&mut self, sources: &[Id], sizes: Vec<Option<(u32, u32)>>, cx: &mut Context<Self>) {
        let Some((pending, started)) = &self.refit else { return };
        // (another import since it was asked: asked again on the next tick)
        if !pending.iter().map(|e| e.source).eq(sources.iter().copied()) {
            return;
        }
        if sizes.iter().any(Option::is_none) && started.elapsed() < std::time::Duration::from_secs(8) {
            return;
        }
        let (pending, _) = self.refit.take().unwrap();
        self.engine.post(|s| s.reconciler.release_sources());
        let workspace = self.workspace().clone();
        let commands: Vec<Command> = pending
            .iter()
            .zip(sizes)
            .filter_map(|(est, size)| {
                let current = workspace.scene(est.scene)?.object(est.object)?.layouts.get(&est.canvas)?;
                let size = size.filter(|_| *current == est.layout)?;
                Some(Command::SetLayout {
                    scene: est.scene,
                    object: est.object,
                    canvas: est.canvas,
                    layout: est.refit(size),
                })
            })
            .collect();
        if commands.is_empty() {
            return;
        }
        let n = commands.len();
        if self.execute(Command::Batch { label: "Size imported objects".into(), commands }, cx).is_ok() {
            self.issue =
                Some(format!("Corrected the size of {n} imported object{}", if n == 1 { "" } else { "s" }).into());
        }
    }

    pub fn begin_gesture(&mut self) {
        self.doc.begin_gesture();
    }

    pub fn end_gesture(&mut self) {
        self.doc.end_gesture();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.doc.undo() {
            self.issue = Some(format!("Undo: {}", change.label).into());
            self.push(change.before, change.after);
            self.note_take();
            self.sync_virtual_camera();
            self.sync_stream_bitrate();
            self.sync_chat();
            self.compact();
            self.fix_selection();
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.doc.redo() {
            self.issue = Some(format!("Redo: {}", change.label).into());
            self.push(change.before, change.after);
            self.note_take();
            self.sync_virtual_camera();
            self.sync_stream_bitrate();
            self.sync_chat();
            self.compact();
            self.fix_selection();
            cx.notify();
        }
    }

    /// Writes the workspace files and empties the journal (on a timer, on quit, after undo).
    /// Opens another workspace in place of this one: this one is saved, the engine is rebuilt from
    /// the other. Not while recording or live.
    pub fn switch_to(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) -> Result<(), String> {
        if self.is_recording() || self.starting.is_some() || self.studio_take.is_some() || runtime().any_stream_running() {
            return Err("Stop recording and streaming first.".into());
        }
        if self.workspace_dir().as_deref() == Some(dir) {
            return Ok(());
        }
        let opened = lightair_store::Package::open(dir, self.starter).map_err(|e| e.to_string())?;
        finish_cut_short(dir);
        self.compact();
        self.package = Some(opened.package);
        self.doc = Document::new(opened.workspace);
        self.migrate();
        let workspace = self.doc.workspace().clone();
        self.selected_scene = workspace.program.or(workspace.scenes.first().map(|s| s.id));
        self.selected_object = None;
        self.also_selected.clear();
        self.selected_track = None;
        self.replays.clear();
        self.refit = None;
        self.mic_history.clear();
        self.last_clip = None;
        self.clips_seen.clear();
        self.stream_kbps_seen = workspace.outputs.stream_bitrate_kbps;
        self.issue = (opened.recovered > 0).then(|| format!("Recovered {} unsaved change(s)", opened.recovered).into());
        self.engine.call(move |s| {
            s.outputs.stop_clips();
            s.reconciler.rebuild(&workspace);
        });
        self.sync_clips();
        self.sync_chat();
        self.sync_virtual_camera();
        self.sync_stream_bitrate();
        self.library_version += 1;
        // opened next time too (not by a copy started on a given workspace: tests, screenshots)
        if std::env::var_os("LIGHTAIR_PROJECT").is_none() {
            let mut prefs = crate::prefs::load_from(&crate::prefs::path());
            prefs.last_workspace = Some(dir.to_path_buf());
            let _ = crate::prefs::save_to(&crate::prefs::path(), &prefs);
        }
        cx.notify();
        Ok(())
    }

    /// Makes a new workspace called `name` beside the open one (in the Workspaces folder), from the
    /// starter, and returns its folder (not opened).
    pub fn create_workspace(&self, name: &str) -> Result<PathBuf, String> {
        let base = self
            .workspace_dir()
            .and_then(|d| d.parent().map(Path::to_path_buf))
            .unwrap_or_else(lightair_platform::paths::workspaces_dir);
        let clean: String = name.trim().chars().map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c }).collect();
        let clean = if clean.is_empty() { "Untitled".to_string() } else { clean };
        let dir = (1..)
            .map(|n| {
                if n == 1 { base.join(format!("{clean}.lightair")) } else { base.join(format!("{clean} {n}.lightair")) }
            })
            .find(|d| !d.exists())
            .unwrap_or_else(|| base.join(format!("{clean}.lightair")));
        let starter = self.starter;
        let name = name.trim().to_string();
        lightair_store::Package::open(&dir, || {
            let mut p = starter();
            p.name = if name.is_empty() { "Untitled".into() } else { name };
            p
        })
        .map_err(|e| e.to_string())?;
        Ok(dir)
    }

    pub fn compact(&mut self) {
        self.compact_package();
        // the packages the show uses, beside it (packages.json, packages-lock.json): read and
        // written on a thread of its own (the store's packages are looked through)
        if let Some(dir) = self.workspace_dir() {
            let workspace = self.doc.workspace().clone();
            let n = crate::packages::next_show_record();
            std::thread::spawn(move || crate::packages::record_show_as(n, &dir, &workspace));
        }
    }

    fn compact_package(&mut self) {
        if let Some(pkg) = &mut self.package
            && let Err(e) = pkg.compact(self.doc.workspace())
        {
            tracing::error!(%e, "compaction failed");
        }
    }

    /// Compacts and waits for it to be on disk (the package writes on its own thread): on quit.
    pub fn save_and_wait(&mut self) {
        // (a recording stopped for the quit: its files finished, its Library entry as it ended)
        self.settle_start(true);
        self.settle_end(true);
        self.track_recording();
        self.track_studio_take();
        self.compact_package();
        if let Some(dir) = self.workspace_dir() {
            crate::packages::record_show(&dir, self.doc.workspace());
        }
        if let Some(pkg) = &self.package {
            pkg.wait();
        }
    }

    pub fn flush(&mut self) {
        if let Some(pkg) = &mut self.package {
            if pkg.pending() > 0 {
                let _ = pkg.flush();
            }
            if pkg.pending() > 200 {
                self.compact();
            }
        }
    }

    // ------------------------------------------------------------ outputs
    /// The recording running now, for guests to record their own along with it: its id (from
    /// when it started), whether it's raw, and its folder (guests' files go under it, in
    /// `guests/`): a raw recording's own folder, or a folder named after the recording's file.
    pub fn guests_recording(&self) -> Option<(String, bool, PathBuf)> {
        if let Some(t) = self.studio_take.as_ref().filter(|t| !t.stopping) {
            return Some((format!("raw-{}", t.item.started_ms), true, t.folder.clone()));
        }
        let p = self.pending.as_ref().filter(|p| !p.stopped)?;
        let file = p.item.files.first()?.path.clone();
        let folder = file.with_extension("");
        Some((format!("rec-{}", p.item.started_ms), false, folder))
    }

    pub fn recording_folder(&self) -> PathBuf {
        self.workspace().outputs.recording.folder.clone().unwrap_or_else(lightair_platform::paths::recordings_dir)
    }

    /// Keeps the replay buffer running exactly when clips are on.
    /// Reads the chat of every destination with a chat channel set (and stops reading the ones
    /// no longer set).
    /// Reads `service` (a tip service) or stops reading it.
    pub fn set_service(&mut self, service: &str, on: bool) {
        self.services.retain(|c| c.platform != service);
        if on {
            self.services.push(lightair_live::Channel { platform: service.into(), channel: "tips".into() });
        }
        self.sync_chat();
    }

    pub(crate) fn sync_chat(&self) {
        let channels: Vec<lightair_live::Channel> = self
            .workspace()
            .outputs
            .destinations
            .iter()
            .filter_map(|d| {
                let platform = d.platform.clone()?;
                // none set: the channel of the account signed in officially there
                let channel = match d.chat.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                    Some(c) => c.to_string(),
                    None => crate::platforms::own_chat_channel(&platform)?,
                };
                Some(lightair_live::Channel { platform, channel })
            })
            .chain(self.services.iter().cloned())
            .collect();
        self.chat.set_channels(&channels);
        if let Some(w) = &self.widgets {
            let instances = self.workspace().sources.values().filter_map(|s| {
                let mut i = lightair_widgets::Instance::from_settings(&s.settings)?;
                // a package widget's own files, from this computer's store
                if let Some(f) = i.files.take() {
                    i.files = crate::packages::local_widget_files(&f, &s.settings);
                }
                Some(i)
            });
            // and the pages the Packages panel draws widget previews from
            w.set_instances(instances.chain(crate::package_pictures::preview_instances()).collect());
        }
    }

    /// Keeps a replay buffer running for each canvas the workspace chooses (one file each when
    /// the Clip button is pressed), and none when Clips are off.
    fn sync_clips(&mut self) {
        let workspace = self.workspace().clone();
        let settings = workspace.outputs.clips.clone();
        let wanted: Vec<Id> = if settings.enabled { settings.targets(&workspace) } else { Vec::new() };
        let several = wanted.len() > 1;
        for canvas in &workspace.canvases {
            let running = runtime().get(OutputKey::Clips(canvas.id)).state.is_running();
            let id = canvas.id;
            if wanted.contains(&id) && !running {
                let cfg = ClipsConfig {
                    canvas: id,
                    // with several, the canvas's name tells the files apart
                    label: several.then(|| canvas.name.clone()),
                    folder: self.recording_folder().join("Clips"),
                    seconds: settings.seconds,
                    encoders: crate::encoding::for_clips(
                        &self.engine.capabilities.encoders,
                        &workspace.outputs.recording,
                        canvas,
                    ),
                };
                self.engine.post(move |s| {
                    let video = s.reconciler.canvas_video(id);
                    if let Err(e) = s.outputs.start_clips(&cfg, video) {
                        tracing::error!(%e, "replay buffer failed to start");
                    }
                });
            } else if !wanted.contains(&id) && running {
                self.engine.post(move |s| s.outputs.stop_clips_of(id));
            }
        }
    }

    // ------------------------------------------------------------ virtual camera

    /// The virtual camera's state now.
    pub fn virtual_camera(&self) -> OutputState {
        runtime().get(OutputKey::VirtualCamera).state
    }

    /// Starts the virtual camera, or stops it.
    pub fn toggle_virtual_camera(&mut self, cx: &mut Context<Self>) {
        if self.virtual_camera().is_running() || matches!(self.virtual_camera(), OutputState::Starting) {
            self.engine.post(|s| s.outputs.stop_virtual_camera());
        } else {
            self.start_virtual_camera();
        }
        cx.notify();
    }

    /// Sets the virtual camera up or takes it away, as its menu offers (`vcam::setup`): Windows
    /// installs Lightair's camera (Windows asks for administrator approval), used from the next
    /// start; macOS opens System Settings where the camera is allowed, or removes the camera
    /// (stopped first).
    pub fn set_up_virtual_camera(&mut self, setup: lightair_host::vcam::Setup, cx: &mut Context<Self>) {
        if setup == lightair_host::vcam::Setup::Remove {
            self.engine.post(|s| s.outputs.stop_virtual_camera());
        }
        if let Err(e) = lightair_host::vcam::set_up(setup) {
            tracing::warn!(%e, ?setup, "virtual camera set-up");
        }
        cx.notify();
    }

    fn start_virtual_camera(&mut self) {
        self.virtual_camera_name = virtual_camera_name();
        let choice = self.workspace().outputs.virtual_camera;
        self.virtual_camera_started = Some(choice);
        let canvas = choice.canvas.filter(|c| self.workspace().canvas(*c).is_some());
        // one scene: on the chosen canvas (its size), else the primary
        let scene = choice.scene.filter(|id| self.workspace().scene(*id).is_some());
        let shape =
            canvas.and_then(|c| self.workspace().canvas(c)).unwrap_or_else(|| self.workspace().primary_canvas());
        let (canvas_id, size) = (shape.id, (shape.width, shape.height, shape.fps_num, shape.fps_den));
        self.engine.post(move |s| {
            let video = canvas.and_then(|f| s.reconciler.canvas_video(f));
            let scene = scene.and_then(|id| s.reconciler.scene_source(id, canvas_id)).map(|source| {
                lightair_host::outputs::VirtualCameraScene {
                    source,
                    width: size.0,
                    height: size.1,
                    fps_num: size.2,
                    fps_den: size.3,
                }
            });
            if let Err(e) = s.outputs.start_virtual_camera(video, scene) {
                tracing::warn!(%e, "virtual camera didn't start");
            }
        });
    }

    /// Which scene the virtual camera shows (`None`: the one on air), kept in the workspace.
    pub fn set_virtual_camera_scene(&mut self, scene: Option<Id>, cx: &mut Context<Self>) {
        let settings = lightair_model::VirtualCameraSettings { scene, ..self.workspace().outputs.virtual_camera };
        let _ = self.execute(Command::SetVirtualCamera { settings }, cx);
    }

    /// Which canvas the virtual camera shows (`None`: the primary), kept in the workspace.
    pub fn set_virtual_camera_canvas(&mut self, canvas: Option<Id>, cx: &mut Context<Self>) {
        let settings = lightair_model::VirtualCameraSettings { canvas, ..self.workspace().outputs.virtual_camera };
        let _ = self.execute(Command::SetVirtualCamera { settings }, cx);
    }

    /// Destinations streaming on Automatic follow the shared bitrate when it changes (Settings,
    /// the remote API, undo): their encoders change rate at once, with no keyframe.
    fn sync_stream_bitrate(&mut self) {
        let kbps = self.workspace().outputs.stream_bitrate_kbps;
        if kbps == self.stream_kbps_seen {
            return;
        }
        self.stream_kbps_seen = kbps;
        let workspace = self.workspace().clone();
        let caps = &self.engine.capabilities.encoders;
        let changes: Vec<(Id, u32)> = workspace
            .outputs
            .destinations
            .iter()
            .filter(|d| d.encoding.is_none())
            .map(|d| (d.id, crate::encoding::for_stream(caps, &workspace, d).video_bitrate_kbps))
            .collect();
        if !changes.is_empty() {
            self.engine.post(move |s| s.outputs.set_stream_bitrates(&changes));
        }
    }

    /// A running virtual camera follows the workspace's choice (restarted when it changes).
    fn sync_virtual_camera(&mut self) {
        if self.virtual_camera().is_running()
            && self.virtual_camera_started != Some(self.workspace().outputs.virtual_camera)
        {
            self.engine.post(|s| s.outputs.stop_virtual_camera());
            self.start_virtual_camera();
        }
    }

    /// Whether a replay buffer is running (the Clip button works).
    pub fn clips_ready(&self) -> bool {
        runtime().clips_ready()
    }

    /// Saves the last moments of every canvas's buffer, a clip each.
    pub fn save_clip(&mut self, cx: &mut Context<Self>) {
        if !self.clips_ready() {
            self.issue = Some("Turn on Clips in Outputs to save clips.".into());
            cx.notify();
            return;
        }
        self.engine.post(|s| {
            s.outputs.save_clip();
        });
    }

    fn announce_clips(&mut self) {
        let workspace = self.workspace().clone();
        for canvas in &workspace.canvases {
            let status = runtime().get(OutputKey::Clips(canvas.id));
            let seen = self.clips_seen.entry(canvas.id).or_insert(0);
            if status.saved_clips <= *seen {
                continue;
            }
            *seen = status.saved_clips;
            let name = status.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            self.issue = Some(format!("Clip saved: {}", name.unwrap_or_default()).into());
            self.last_clip = status.path.clone();
            if let (Some(dir), Some(path)) = (self.workspace_dir(), status.path.clone()) {
                let seconds = workspace.outputs.clips.seconds as u64;
                let started = chrono::Utc::now().timestamp_millis() - seconds as i64 * 1000;
                let mut title = format!("Clip · {}", chrono::Local::now().format("%-d %b, %H:%M:%S"));
                if workspace.canvases.len() > 1 && workspace.outputs.clips.targets(&workspace).len() > 1 {
                    title = format!("{title} · {}", canvas.name);
                }
                let mut item = Item::new(Kind::Clip, title, vec![ItemFile::new(path)], started);
                item.duration_ms = Some(seconds * 1000);
                let thumb = recordings::thumbnails_dir(&dir).join(format!("{}.png", item.id));
                item.thumbnail = Some(thumb.clone());
                self.thumbnails.push(ThumbnailRequest { path: thumb });
                self.index_add(&dir, item);
            }
        }
    }

    pub fn is_recording(&self) -> bool {
        runtime().any_recording_running()
            || (self.ending.is_none()
                && lightair_host::audio_host::STEMS_RUNNING.load(std::sync::atomic::Ordering::Relaxed))
            || self.is_taking()
            || self.starting.is_some()
    }

    /// Whether a finished video is being recorded (not only sound, or only parts): it can go on in a
    /// new file.
    pub fn is_recording_video(&self) -> bool {
        self.workspace().canvases.iter().any(|c| runtime().get(OutputKey::Recording(c.id)).state.is_running())
    }

    /// Whether the recording whose parts are being kept is paused.
    pub fn studio_take_paused(&self) -> bool {
        self.studio_take.as_ref().is_some_and(|t| !t.stopping && t.paused())
    }

    /// Whether a recording's parts are being kept (Raw), and it isn't stopping yet.
    pub fn is_taking(&self) -> bool {
        self.studio_take.as_ref().is_some_and(|t| !t.stopping)
    }

    /// The parts being kept, for the Outputs panel: how long they've recorded, whether they're paused,
    /// how many pictures there are and the parts' size so far (as the last tick read it).
    pub fn studio_take_status(&self) -> Option<(std::time::Duration, bool, usize, u64)> {
        let t = self.studio_take.as_ref().filter(|t| !t.stopping)?;
        Some((t.elapsed(), t.paused(), t.tracks.len(), t.bytes))
    }

    /// How long the studio_take has run.
    pub fn studio_take_elapsed(&self) -> Option<std::time::Duration> {
        self.studio_take.as_ref().filter(|t| !t.stopping).map(StudioTakeRun::elapsed)
    }

    /// Follows a recording's parts from here on: everything beside their files (the scene, the pointer,
    /// clicks and keys, what the screens show, the widgets' data) and the Library entry, which the
    /// videos join.
    fn keep_parts(
        &mut self,
        workspace: &Arc<Workspace>,
        parts: recording::Parts,
        at: Option<std::time::Instant>,
        tracks: Vec<lightair_host::studio_take::Track>,
        audio: Vec<(PathBuf, String, &'static str, Option<serde_json::Value>)>,
        title: String,
    ) {
        let recording::Parts { folder, timeline, cuts, widgets, data, .. } = parts;
        let fps = (workspace.primary_canvas().fps_num, workspace.primary_canvas().fps_den);
        // the scene as it is: what the studio_take doesn't record (images, text, colours) rebuilt in
        // the Editor, and where everything was
        if let Some(scene) = lightair_store::studio_take_scene::StudioTakeScene::of(workspace, &folder) {
            let _ = scene.write(&folder);
        }
        // the pointer, clicks and keys
        let recorder_began = std::time::Instant::now();
        let recorder = lightair_platform::input::Recorder::start(120);
        let log = lightair_store::input_log::Writer::create(&folder.join("input.bin"), recorder.listening).ok().map(
            |mut w| {
                use lightair_store::input_log::{Entry, Record};
                // the screen recorded: its display, or its window where it is now (else the main display)
                let screen = workspace.sources.values().find(|s| {
                    s.kind == lightair_model::kinds::SCREEN && tracks.iter().any(|t| t.screen && t.source == s.id)
                });
                let frame =
                    screen.and_then(|s| match s.settings["mode"].as_i64().unwrap_or(lightair_model::kinds::DISPLAY) {
                        lightair_model::kinds::WINDOW => {
                            lightair_platform::input::window_frame(s.settings["window"].to_string().trim_matches('"'))
                        }
                        _ => s.settings["display"].as_str().and_then(lightair_platform::input::display_frame),
                    });
                let (x, y, dw, dh) = frame.unwrap_or_else(lightair_platform::input::main_display);
                let at = std::time::Duration::ZERO;
                let _ = w.write(&[
                    Record { at, entry: Entry::Display { x, y } },
                    Record { at, entry: Entry::DisplaySize { w: dw, h: dh } },
                ]);
                w
            },
        );
        // how its screen zooms live, for the take's own zooms
        let zoom =
            tracks.iter().find(|t| t.screen).and_then(|t| lightair_host::pointer::look_for(workspace, t.source)).cloned();
        let views = lightair_store::views::Writer::create(&folder.join(lightair_store::views::FILE))
            .inspect_err(|e| tracing::warn!(%e, "raw recording: what its screens show can't be kept"))
            .ok();
        let mut files = track_files(&tracks);
        files.extend(self.pending.iter().filter(|p| p.raw).flat_map(Pending::videos));
        let mut item = Item::new(Kind::StudioTake, title, files, chrono::Utc::now().timestamp_millis());
        let workspace_dir = self.workspace_dir();
        if let Some(dir) = &workspace_dir {
            item.thumbnail = Some(recordings::thumbnails_dir(dir).join(format!("{}.png", item.id)));
            // written now, so a studio_take cut short is still in the Library
            self.index_add(dir, item.clone());
        }
        // the clock is the files': from the first picture written (until one is, from when they all
        // begin; with no pictures, from then on)
        let now = std::time::Instant::now();
        let started = at.unwrap_or(now);
        self.studio_take = Some(StudioTakeRun {
            fewer: (None, false),
            workspace: workspace_dir,
            folder,
            item,
            started,
            recorder: Some(recorder),
            recorder_began,
            log,
            views,
            #[cfg(any(target_os = "macos", windows))]
            keeper: lightair_host::take_views::Keeper::new(fps),
            rests: Default::default(),
            clocked: tracks.is_empty(),
            timeline_saved: now - std::time::Duration::from_secs(2),
            tracks,
            audio,
            stopping: false,
            thumbnail_due: Some(std::time::Instant::now() + std::time::Duration::from_secs(3)),
            pauses: Vec::new(),
            zoom,
            bytes: 0,
            timeline: Some(timeline),
            cuts: Some(cuts),
            chat_from: self.chat.history().last().map_or(0, |e| e.id),
            blurs: Default::default(),
            blank: Default::default(),
            widgets,
            failed: Vec::new(),
        });
        if let Some(t) = &mut self.studio_take {
            t.note_blurs(workspace, 0);
        }
        for (source, name, kept) in data {
            self.record_widget(&source, &name, kept);
        }
    }

    fn stop_studio_take(&mut self, cx: &mut Context<Self>) {
        // (the cameras' background effects as they are now, for the take to keep)
        let workspace = self.workspace().clone();
        self.note_starts();
        let Some(t) = &mut self.studio_take else { return };
        if t.stopping {
            return;
        }
        t.stopping = true;
        if t.paused() {
            let now = t.started.elapsed();
            if let Some(p) = t.pauses.last_mut() {
                p.1 = Some(now);
            }
        }
        t.item.duration_ms = Some(t.elapsed().as_millis() as u64);
        t.settle_starts();
        // each overlay's place in the video it shares, now that video's own start is known
        for k in t.tracks.iter().filter(|k| k.shared.is_some()) {
            let sheet = t.tracks.iter().find(|f| f.key == k.key && f.shared.as_ref().is_some_and(|s| s.first));
            if let Err(e) = k.write_slot(sheet.map_or(0, |f| f.start_ms)) {
                tracing::warn!(%e, "raw recording: an overlay's place couldn't be written");
            }
        }
        self.engine.post(|s| s.outputs.stop_recording());
        // (the sound files end with the last of the mix, which takes the engine a moment: what's written with
        // them known follows in `settle_end`. Until it has, the folder still says it isn't finished, so one
        // cut short here is recovered like any other)
        let rx = self.ask_engine(|s| s.reconciler.stop_multitrack(), |this, _| this.settle_end(false), cx);
        // what the person is to know of it
        let mut trouble = None;
        let chat = self.chat.clone();
        let Some(t) = &mut self.studio_take else { return };
        // what was on air and when, and the chat and events the take's widgets were fed
        let duration_ms = t.item.duration_ms.unwrap_or(0);
        #[cfg(any(target_os = "macos", windows))]
        t.keep_views(&workspace, true);
        t.views = None;
        if let Some(timeline) = t.timeline.take() {
            timeline.finish(duration_ms);
        }
        if let Some(Err(e)) = t.cuts.take().map(|c| c.finish(duration_ms)) {
            tracing::warn!(%e, "raw recording: its privacy cuts");
            trouble = Some(format!("The privacy cuts couldn't all be written for the Editor ({e}): check the recording there before you share it."));
        }
        let events: Vec<serde_json::Value> = chat
            .since(t.chat_from)
            .into_iter()
            .filter_map(|e| {
                let wall = std::time::Duration::from_millis(e.ts_ms.saturating_sub(t.item.started_ms).max(0) as u64);
                let at = t.file_time(wall)?.as_millis() as u64;
                Some(serde_json::json!({ "at_ms": at.min(duration_ms), "event": e }))
            })
            .collect();
        if !events.is_empty() {
            let doc = serde_json::json!({ "started_ms": t.item.started_ms, "events": events });
            if let Ok(text) = serde_json::to_string_pretty(&doc) {
                let _ = std::fs::write(t.folder.join("events.json"), text);
            }
        }
        if let Some(r) = t.recorder.take() {
            let rest = t.records(r.stop());
            let rest = t.rests.told(rest);
            if let Some(w) = &mut t.log {
                let _ = w.write(&rest);
                let _ = w.flush();
            }
        }
        // the widgets kept as data
        let pauses = t.file_pauses();
        let mut kept: Vec<&String> = t.widgets.values().flatten().collect();
        kept.sort_unstable();
        kept.dedup();
        for id in kept {
            if let Some(Err(why)) =
                self.widgets.as_ref().map(|w| w.finish_recording(id, duration_ms, pauses.clone(), None))
            {
                tracing::warn!(%why, "raw recording: a widget's data");
                trouble.get_or_insert(format!("A widget isn't whole in the recording's parts: {why}"));
            }
        }
        let videos = t.videos_json(self.pending.as_ref());
        self.ending = Some((TakeEnd { workspace, videos, trouble }, rx));
        cx.notify();
    }

    /// The sound files of a Raw recording that stopped are finished: what it's made of is written, which is
    /// what says the recording is whole. When the engine says so, or now (`wait`: Lightair is quitting).
    fn settle_end(&mut self, wait: bool) {
        let Some((_, rx)) = &self.ending else { return };
        let report = match wait {
            true => rx.recv().ok().flatten(),
            false => match rx.try_recv() {
                Ok(report) => report,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            },
        };
        let Some((TakeEnd { workspace, videos, mut trouble }, _)) = self.ending.take() else { return };
        let Some(t) = &mut self.studio_take else { return };
        if report.is_none() && !t.audio.is_empty() {
            trouble.get_or_insert("The sound files couldn't be finished: some of their sound may be missing.".into());
        }
        let duration_ms = t.item.duration_ms.unwrap_or(0);
        // the files written (each with its track's name, from when they started)
        if let Some(r) = &report {
            let named = std::mem::take(&mut t.audio);
            t.audio = r
                .files
                .iter()
                .map(|f| match named.iter().find(|(p, _, _, _)| p == f) {
                    Some((_, n, role, strip)) => (f.clone(), n.clone(), *role, strip.clone()),
                    None => (f.clone(), String::new(), "track", None),
                })
                .collect();
        }
        let sidecar = t.sidecar(&workspace, &videos, duration_ms, report.as_ref().map(|r| (r.start_ns, r.sample_rate)));
        let studio_take_json = t.folder.join("take.json");
        let timeline_json = t.folder.join(lightair_store::raw_timeline::FILE);
        let events_json = t.folder.join("events.json");
        match write_json(&studio_take_json, &sidecar) {
            Ok(()) => drop(std::fs::remove_file(t.folder.join(recordings::UNFINISHED))),
            Err(e) => tracing::error!(%e, "raw recording: what it's made of couldn't be written"),
        }
        // its look, with the zooms its screen had live: the Editor and the export zoom where the
        // picture did (not on every click when the scene's zoom is off or on its key)
        let duration_ms = t.item.duration_ms.unwrap_or(0);
        let log = lightair_store::input_log::Log::read(&t.folder.join("input.bin")).ok();
        let mut edit = lightair_render::edit::Edit::new(duration_ms.max(1));
        edit.zooms = t.zooms(log.as_ref(), duration_ms);
        // the keys as its screen showed them live, so the Editor starts from them
        if let Some(look) = &t.zoom {
            edit.keys = look.keys;
            edit.click_sound = look.click_sound;
        }
        let edit_json = t.folder.join("edit.json");
        let edit_saved = edit.save(&edit_json).is_ok();
        t.item.files.extend(t.audio.iter().map(|(f, _, _, _)| ItemFile::new(f.clone())));
        t.item.files.push(ItemFile::new(t.folder.join("input.bin")));
        t.item.files.push(ItemFile::new(studio_take_json));
        t.item.files.push(ItemFile::new(timeline_json));
        t.item.files.push(ItemFile::new(t.folder.join(lightair_store::views::FILE)));
        for f in [lightair_store::privacy_cuts::FILE, lightair_store::privacy_cuts::SLATE_FILE] {
            t.item.files.push(ItemFile::new(t.folder.join(f)));
        }
        t.item.files.push(ItemFile::new(events_json));
        if edit_saved {
            t.item.files.push(ItemFile::new(edit_json));
        }
        if let Some(text) = trouble {
            self.set_notice(text, true, None);
        }
    }

    /// Asks the engine for `f` without waiting; `then` runs here once it has answered (or never will).
    fn ask_engine<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut lightair_host::engine::EngineState) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> std::sync::mpsc::Receiver<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        let (told, heard) = futures_channel::oneshot::channel::<()>();
        self.engine.post(move |s| {
            let _ = tx.send(f(s));
            let _ = told.send(());
        });
        cx.spawn(async move |this, cx| {
            let _ = heard.await;
            let _ = this.update(cx, |this, cx| {
                then(this, cx);
                cx.notify();
            });
        })
        .detach();
        rx
    }

    /// The document changed: a raw take running notes what's on air now (shown, hidden, moved,
    /// switched), and starts a file for each recorded source that shows for the first time.
    fn note_take(&mut self) {
        // (one that's starting was given the document as it was: this comes after)
        if self.starting.is_some() {
            return self.settle_start(true);
        }
        let workspace = self.workspace().clone();
        let Some(t) = &mut self.studio_take else { return };
        if t.stopping {
            return;
        }
        // widgets that show for the first time: kept as data, or their picture recorded; and one
        // whose data can't go on: its picture from now
        let mut new = Vec::new();
        let Some(cuts) = &t.cuts else { return };
        for (source, name) in take_showing(&workspace, cuts) {
            if let Some(Some(id)) = t.widgets.get(&source.id) {
                let Some(why) = self.widgets.as_ref().and_then(|w| w.recording_failed(id)) else { continue };
                let (length, pauses) = (t.elapsed().as_millis() as u64, t.file_pauses());
                if let Some(w) = &self.widgets {
                    let _ = w.finish_recording(id, length, pauses, Some(why.clone()));
                }
                t.widgets.insert(source.id, None);
                t.kept_as_picture(source.id, name, why);
            } else if !t.widgets.contains_key(&source.id)
                && let Some(kept) = widget_data(&source)
            {
                match kept {
                    Ok(k) => new.push((source, name, k)),
                    Err(why) => {
                        t.widgets.insert(source.id, None);
                        t.kept_as_picture(source.id, name, why);
                    }
                }
            }
        }
        for (source, name, kept) in new {
            self.record_widget(&source, &name, kept);
        }
        let Some(t) = &mut self.studio_take else { return };
        let at = t.elapsed().as_millis() as u64;
        let paused = t.paused();
        let (Some(timeline), Some(cuts)) = (&mut t.timeline, &mut t.cuts) else { return };
        timeline.note(&workspace, at);
        cuts.changed(&workspace, at);
        t.note_blurs(&workspace, at);
        let (Some(timeline), Some(cuts)) = (&mut t.timeline, &mut t.cuts) else { return };
        let have: Vec<Id> = t.tracks.iter().filter(|k| k.until_ms.is_none()).map(|k| k.source).collect();
        let showing: Vec<Id> = take_showing(&workspace, cuts).iter().map(|(s, _)| s.id).collect();
        let wants: Vec<_> =
            take_wants(&workspace, timeline, cuts).into_iter().filter(|w| !have.contains(&w.source.id)).collect();
        if wants.is_empty() {
            // (what shows, for the places overlays share)
            self.engine.post(move |s| {
                if let Some(take) = s.studio_take.as_mut() {
                    take.note(&showing, at);
                }
            });
            return;
        }
        let added = self.engine.call(move |s| match s.studio_take.as_mut() {
            Some(take) => {
                take.note(&showing, at);
                take.add(wants, at, paused, &mut s.outputs)
                    .map(|_| (take.tracks.clone(), std::mem::take(&mut take.failed)))
            }
            None => Err("the take has ended".into()),
        });
        let Some(t) = &mut self.studio_take else { return };
        match added {
            Ok((tracks, failed)) => {
                t.tracks = tracks;
                t.settle_starts();
                t.note_blurs(&workspace, at);
                let new: Vec<ItemFile> =
                    track_files(&t.tracks).into_iter().filter(|f| !t.item.files.iter().any(|x| x.path == f.path)).collect();
                t.item.files.extend(new);
                if let Some(text) = recording::parts_missing(&failed) {
                    self.set_notice(text, true, None);
                }
            }
            Err(e) => tracing::warn!(%e, "raw recording: a source shown during the take isn't recorded"),
        }
    }

    /// The privacy cut went on, off or to another slate: a raw take running keeps when, and what
    /// the slate shows.
    pub fn note_privacy(&mut self) {
        self.settle_start(true);
        let cut = lightair_host::program::privacy::get();
        let workspace = self.workspace().clone();
        let Some(t) = &mut self.studio_take else { return };
        let at = t.elapsed().as_millis() as u64;
        let Some(cuts) = t.cuts.as_mut().filter(|_| !t.stopping) else { return };
        if let Err(e) = cuts.note(cut.map(|c| c.slate), &workspace, at) {
            tracing::warn!(%e, "raw recording: a privacy cut couldn't be written yet");
        }
        // (what the slate shows is recorded too)
        self.note_take();
    }

    /// Starts keeping `source`'s widget as data in the running take; where it can't be, its
    /// picture is recorded (with the next note of what's on air) and the take says why.
    fn record_widget(&mut self, source: &lightair_model::Source, name: &str, kept: WidgetData) {
        let canvas = self.workspace().primary_canvas();
        let fps = (canvas.fps_num.max(1), canvas.fps_den.max(1));
        let Some(t) = &mut self.studio_take else { return };
        // (another object of the same widget: the one recording serves both)
        let already = t.widgets.iter().find(|(s, id)| **s != source.id && id.as_ref() == Some(&kept.id)).map(|(s, _)| *s);
        let setup = lightair_widgets::take::Setup {
            take: t.folder.clone(),
            source: source.id.to_string(),
            name: name.to_string(),
            drawn: kept.drawn,
            size: kept.size,
            zoom: source.settings["zoom"].as_i64().unwrap_or(100).clamp(25, 500) as f64 / 100.0,
            css: source.settings["css"].as_str().unwrap_or("").to_string(),
            fps,
            started: t.started,
            started_ms: chrono::Utc::now().timestamp_millis() - t.started.elapsed().as_millis() as i64,
        };
        let begun = match already {
            Some(_) => Ok(()),
            None => self.widgets.as_ref().map_or(Err("Lightair's widgets aren't running".into()), |w| w.record(&kept.id, &setup)),
        };
        match begun {
            Ok(()) => {
                let folder = widget_folder(already.unwrap_or(source.id));
                if let Some(cuts) = &mut t.cuts {
                    cuts.kept_as_data(source.id, folder.clone(), kept.effects.clone());
                }
                if let Some(timeline) = &mut t.timeline {
                    timeline.kept_as_data(source.id, folder, kept.effects);
                }
                t.widgets.insert(source.id, Some(kept.id));
            }
            Err(why) => {
                tracing::warn!(%why, name, "raw recording: a widget is recorded as its picture");
                t.kept_as_picture(source.id, name.to_string(), why);
                t.widgets.insert(source.id, None);
                self.recheck_take = true;
            }
        }
    }

    /// Puts the stills made of raw recordings that hide something in their Library entries; the
    /// picture taken of the program while one recorded goes.
    fn take_made_stills(&mut self) {
        for (workspace, id, still) in crate::take_stills::made() {
            let Some(mut item) = Index::load(&workspace).get(id).cloned() else { continue };
            if let Some(old) = item.thumbnail.replace(still.clone()).filter(|old| *old != still) {
                let _ = std::fs::remove_file(old);
            }
            self.index_add(&workspace, item);
        }
    }

    /// Notes when each finished video's first picture is from, beside the parts.
    fn note_starts(&mut self) {
        #[cfg(any(target_os = "macos", windows))]
        if let Some(p) = self.pending.as_mut().filter(|p| p.raw && !p.stopped) {
            for (canvas, _) in &p.canvases {
                if !p.began.contains_key(canvas)
                    && let Some(at) = lightair_host::own_outputs::recording_began(*canvas)
                {
                    p.began.insert(*canvas, at);
                }
            }
        }
    }

    /// Follows the parts being kept: their logs to disk every second, the still, and the Library
    /// entry once every file has stopped (the videos' too).
    fn track_studio_take(&mut self) {
        self.note_starts();
        // a widget that can't be kept as data any more: its picture from now
        let failed = self.studio_take.as_ref().filter(|t| !t.stopping).is_some_and(|t| {
            let w = self.widgets.as_ref();
            t.widgets.values().flatten().any(|id| w.is_some_and(|w| w.recording_failed(id).is_some()))
        });
        if std::mem::take(&mut self.recheck_take) || failed {
            self.note_take();
        }
        let Some(t) = &mut self.studio_take else { return };
        if !t.stopping {
            let blank = t.blank_pages();
            if !blank.is_empty() {
                tracing::warn!(?blank, "raw recording: pages that have drawn nothing");
                let names = blank.iter().map(|n| format!("“{n}”")).collect::<Vec<_>>().join(", ");
                self.issue = Some(
                    match blank.len() {
                        1 => format!("{names} hasn't drawn anything, so it's blank in the recording. Reload it in Live."),
                        _ => format!("{names} haven't drawn anything, so they're blank in the recording. Reload them in Live."),
                    }
                    .into(),
                );
            }
            t.settle_starts();
            #[cfg(any(target_os = "macos", windows))]
            if t.clocked {
                t.keep_views(self.doc.workspace(), false);
            }
            // (one that stops abruptly has it up to here)
            if t.timeline_saved.elapsed() > std::time::Duration::from_secs(2) {
                let videos = t.videos_json(self.pending.as_ref());
                t.save_so_far(self.doc.workspace(), &videos);
            }
            let files = track_files(&t.tracks);
            let files = files.iter().map(|f| &f.path).chain(t.audio.iter().map(|a| &a.0));
            t.bytes = files.filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum();
        }
        if let Some(r) = t.recorder.as_ref().filter(|_| t.clocked) {
            let records = t.records(r.take());
            let records = t.rests.told(records);
            if let Some(w) = &mut t.log {
                let _ = w.write(&records);
                let _ = w.flush();
            }
        }
        if t.thumbnail_due.is_some_and(|d| d <= std::time::Instant::now()) {
            t.thumbnail_due = None;
            if let Some(path) = t.item.thumbnail.clone() {
                self.thumbnails.push(ThumbnailRequest { path });
            }
        }
        // (its sound files are being finished)
        if self.ending.is_some() {
            return;
        }
        let Some(t) = &self.studio_take else { return };
        // (the videos are on their way into its entry)
        if self.pending.as_ref().is_some_and(|p| p.raw) {
            return;
        }
        if !t.stopping || !self.engine.call(|s| s.studio_take.as_ref().is_none_or(|t| t.finished())) {
            return;
        }
        // the per-source canvases go once their files have stopped
        self.engine.post(|s| s.studio_take = None);
        let Some(mut t) = self.studio_take.take() else { return };
        if t.thumbnail_due.is_some() {
            t.item.thumbnail = None;
        }
        t.item.files.retain(|f| f.path.exists());
        let name = t.item.main_file().filter(|_| t.item.videos().next().is_some()).unwrap_or(&t.folder);
        let name = name.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(dir) = t.workspace {
            let id = t.item.id;
            self.index_add(&dir, t.item);
            self.last_studio_take = Some((dir, id));
        }
        // (a warning about it stays)
        if self.notice_shown().is_none() {
            self.issue = Some(format!("Recording saved: {name}").into());
        }
    }

    /// Writes an item to a workspace's recordings index (and tells the Library).
    fn index_add(&mut self, workspace: &std::path::Path, item: Item) {
        if let Err(e) = Index::add_to(workspace, item) {
            tracing::warn!(%e, "couldn't write the recordings index");
        }
        self.library_version += 1;
    }

    /// Follows the recording on its way into the Library: split files as they start, the
    /// still, and its entry once every output and the multitrack files are done.
    /// The disk and auto-record watch, once a second (`rec_watch`).
    fn watch_recording(&mut self, cx: &mut Context<Self>) {
        use crate::rec_watch::{Action, Inputs};
        let workspace = self.workspace();
        let recording = runtime().any_recording_running() || self.is_taking();
        let (mut bytes, mut behind) = (0, false);
        for c in &workspace.canvases {
            let s = runtime().get(OutputKey::Recording(c.id));
            bytes += s.bytes;
            behind |= s.write_behind;
        }
        // (and the parts, when they're kept: what fills the drive is all of it)
        if let Some(t) = &self.studio_take {
            bytes += t.bytes;
            behind |= t.tracks.iter().any(|k| runtime().get(OutputKey::Recording(k.key)).write_behind);
        }
        // a test copy can pretend the drive holds so many bytes, filling `LIGHTAIR_TEST_FILL`
        // times faster than it is written
        let test_free = std::env::var("LIGHTAIR_TEST_FREE_BYTES").ok().and_then(|v| v.trim().parse::<u64>().ok());
        if test_free.is_some() {
            bytes = bytes.saturating_mul(
                std::env::var("LIGHTAIR_TEST_FILL").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(1),
            );
        }
        let free = recording
            .then(|| match test_free {
                Some(f) => Some(f.saturating_sub(bytes)),
                None => lightair_platform::files::space(&self.recording_folder()).map(|(free, _)| free),
            })
            .flatten();
        let streams = runtime().streams();
        let rec = &workspace.outputs.recording;
        let inputs = Inputs {
            now: std::time::Instant::now(),
            recording,
            paused: runtime().recording().paused,
            bytes,
            free,
            write_behind: behind,
            live: streams.iter().any(|(_, s)| matches!(s.state, OutputState::Active { .. })),
            streaming: streams.iter().any(|(_, s)| s.state.is_running()),
            record_while_live: rec.record_while_live,
            warn_minutes: rec.disk_warn_minutes,
            stop_when_full: rec.stop_when_full,
        };
        let file = runtime().recording().path;
        for action in self.rec_watch.tick(&inputs) {
            match action {
                Action::Notice(text) => {
                    tracing::warn!(%text, "recording watch");
                    self.set_notice(text, false, None);
                    cx.notify();
                }
                Action::ClearNotice(text) => {
                    if self.issue.as_deref() == Some(text.as_str()) {
                        self.issue = None;
                        self.notice = None;
                        cx.notify();
                    }
                }
                Action::Stop(text) => {
                    tracing::warn!(%text, "recording watch: stopping");
                    self.toggle_recording(cx);
                    self.set_notice(text, true, file.clone());
                    cx.notify();
                }
                Action::StartForLive | Action::StopForLive => {
                    let start = action == Action::StartForLive;
                    tracing::info!(start, "recording follows the stream");
                    if start != self.is_recording() {
                        self.toggle_recording(cx);
                    }
                    self.issue =
                        Some(if start { "Recording while live" } else { "Recording stopped with the stream" }.into());
                    cx.notify();
                }
            }
        }
    }

    fn set_notice(&mut self, text: String, error: bool, file: Option<std::path::PathBuf>) {
        let text: SharedString = text.into();
        self.issue = Some(text.clone());
        self.notice = Some(Notice { text, error, file });
    }

    /// The warning or error the status line shows now, if `issue` is one.
    pub fn notice_shown(&self) -> Option<&Notice> {
        self.notice.as_ref().filter(|n| self.issue.as_ref() == Some(&n.text))
    }

    /// The recording's disk as the last tick saw it (time left, bitrate, write speed), while one runs.
    pub fn disk_status(&self) -> Option<crate::rec_watch::DiskStatus> {
        self.rec_watch.status
    }

    fn track_recording(&mut self) {
        let chat = self.chat.clone();
        let Some(p) = &mut self.pending else { return };
        if let Some(m) = &mut p.moments {
            let status = runtime().recording();
            let recorded = match status.state {
                OutputState::Active { since } if !status.paused && !p.stopped => Some(status.recorded(since)),
                _ => None,
            };
            m.tick(recorded, &chat);
        }
        let mut split = false;
        for (canvas, label) in &p.canvases {
            if let Some(path) = runtime().get(OutputKey::Recording(*canvas)).path
                && !p.item.files.iter().any(|f| f.path == path)
            {
                p.item.files.push(ItemFile { canvas: label.clone(), ..ItemFile::new(path) });
                split = true;
            }
        }
        // (a new file is in the Library entry from its start: one cut short has them all)
        if split {
            let (dir, mut item) = (p.workspace.clone(), p.item.clone());
            if p.raw
                && let Some(t) = &mut self.studio_take
            {
                add_files(&mut t.item, p.videos());
                item = t.item.clone();
            }
            self.index_add(&dir, item);
        }
        let Some(p) = &mut self.pending else { return };
        if p.thumbnail_due.is_some_and(|t| t <= std::time::Instant::now()) {
            p.thumbnail_due = None;
            if let Some(path) = p.item.thumbnail.clone() {
                self.thumbnails.push(ThumbnailRequest { path });
            }
        }
        let Some(p) = &self.pending else { return };
        let running = p.canvases.iter().any(|(c, _)| runtime().get(OutputKey::Recording(*c)).state.is_running());
        if !p.stopped || p.multitrack || running {
            return;
        }
        let Some(mut p) = self.pending.take() else { return };
        // with the parts kept: theirs is the entry
        if p.raw {
            p.item.files.retain(|f| f.path.exists());
            let mut files = p.videos();
            if let Some(m) = p.moments.take() {
                let videos: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
                files.extend(m.finish(&videos).into_iter().map(ItemFile::new));
            }
            if let Some(t) = &mut self.studio_take {
                add_files(&mut t.item, files);
            }
            return;
        }
        // a still that never came (stopped within seconds): none
        if p.thumbnail_due.is_some() {
            p.item.thumbnail = None;
        }
        // files that were never written (it failed to start)
        p.item.files.retain(|f| f.path.exists());
        if p.item.files.is_empty() {
            let mut index = Index::load(&p.workspace);
            index.items.retain(|i| i.id != p.item.id);
            let _ = index.save(&p.workspace);
            self.library_version += 1;
            return;
        }
        if p.item.duration_ms.is_none() {
            p.item.duration_ms = p.item.files.iter().find_map(|f| recordings::mp4_duration_ms(&f.path));
        }
        // its moments log beside each picture file, kept with the item
        if let Some(m) = p.moments.take() {
            let videos: Vec<PathBuf> =
                p.item.files.iter().map(|f| f.path.clone()).filter(|f| crate::moments_log::is_video(f)).collect();
            p.item.files.extend(m.finish(&videos).into_iter().map(ItemFile::new));
        }
        let (dir, item) = (p.workspace, p.item);
        self.index_add(&dir, item);
    }

    pub fn pause_recording(&mut self, cx: &mut Context<Self>) {
        self.settle_start(true);
        let mut pause = !runtime().recording().paused;
        // a Studio take keeps its own pauses (its input log leaves them out)
        if let Some(t) = &mut self.studio_take
            && !t.stopping
        {
            pause = !t.paused();
            let now = t.started.elapsed();
            if pause {
                t.pauses.push((now, None));
            } else if let Some(p) = t.pauses.last_mut() {
                p.1 = Some(now);
            }
        }
        self.engine.post(move |s| {
            s.outputs.pause_recording(pause);
            s.reconciler.pause_multitrack(pause);
        });
        cx.notify();
    }

    /// Stops the multitrack audio files and writes what they hold beside them
    /// ("<name>.multitrack.json": the files, their rate and length, and when they started).
    fn finish_multitrack(&mut self, cx: &mut Context<Self>) {
        let Some((base, named)) = self.multitrack_files.take() else { return };
        let Some(report) = self.engine.call(|s| s.reconciler.stop_multitrack()) else {
            self.issue = Some("Multitrack audio couldn't be finished.".into());
            cx.notify();
            return;
        };
        let names: Vec<String> =
            report.files.iter().filter_map(|f| f.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        let ws = self.workspace().clone();
        let guests = show_guests(&ws);
        let tracks: Vec<serde_json::Value> = report
            .files
            .iter()
            .map(|f| {
                let strip = named.iter().find(|(p, _, _)| p == f);
                serde_json::json!({
                    "file": f.file_name().map(|n| n.to_string_lossy().into_owned()),
                    "name": strip.map(|(_, n, _)| n.clone()),
                    // a remote guest's sound as heard on the call (their own recording arrives beside it)
                    "guest": strip.and_then(|(_, n, _)| guest_strip(&ws, &guests, n)),
                    // an unbaked file: its strip's settings, to play it as heard
                    "strip": strip.and_then(|(_, _, s)| s.clone()),
                })
            })
            .collect();
        let sidecar = serde_json::json!({
            "files": names,
            // whose sound each file is
            "tracks": tracks,
            "sample_rate": report.sample_rate,
            "frames": report.frames,
            "seconds": report.frames as f64 / report.sample_rate as f64,
            "start_ns": report.start_ns,
        });
        let path = self.recording_folder().join(format!("{base}.multitrack.json"));
        if let Ok(text) = serde_json::to_string_pretty(&sidecar) {
            let _ = std::fs::write(&path, text);
        }
        if let Some(p) = &mut self.pending {
            p.item.files.extend(report.files.iter().map(|f| ItemFile::new(f.clone())));
            p.item.files.push(ItemFile::new(path));
            if p.item.kind == Kind::Multitrack {
                p.item.duration_ms = Some(report.frames * 1000 / report.sample_rate.max(1) as u64);
            }
            p.multitrack = false;
            p.stopped = true;
        }
        self.issue = Some(format!("Recorded {} audio files", report.files.len()).into());
        cx.notify();
    }

    pub fn add_marker(&mut self, cx: &mut Context<Self>) {
        self.settle_start(true);
        let n = runtime().recording().markers + 1;
        let ok = self.engine.call(move |s| s.outputs.add_marker(&format!("Marker {n}")));
        let status = runtime().recording();
        if ok
            && let Some(p) = &mut self.pending
            && let OutputState::Active { since } = status.state
        {
            let at_ms = status.recorded(since).as_millis() as u64;
            p.item.markers.push(Marker { at_ms, label: format!("Marker {n}") });
        }
        if ok && let Some(t) = &mut self.studio_take {
            let at_ms = t.elapsed().as_millis() as u64;
            t.item.markers.push(Marker { at_ms, label: format!("Marker {n}") });
        }
        self.issue = Some(if ok {
            format!("Marker {n} added").into()
        } else {
            "Markers need a recording in MP4 or MOV.".into()
        });
        cx.notify();
    }

    pub fn split_recording(&mut self, cx: &mut Context<Self>) {
        if self.engine.call(|s| s.outputs.split_recording()) {
            self.issue = Some("Continuing in a new file".into());
        } else if self.is_taking() {
            self.issue = Some("There's no video to continue in a new file: parts stay whole.".into());
        }
        cx.notify();
    }

    /// Starts every enabled destination.
    pub fn go_live(&mut self, cx: &mut Context<Self>) {
        self.go_live_to(None, cx);
    }

    /// Starts every enabled destination (in order, each confirmed before the next, unless
    /// "Start together" is on), or just `only` (a destination that failed, again).
    pub fn go_live_to(&mut self, only: Option<Id>, cx: &mut Context<Self>) {
        let workspace = self.workspace().clone();
        // One named destination starts whether or not it's included in going live (it was asked
        // for); the whole list is the included ones.
        let enabled: Vec<_> =
            workspace.outputs.destinations.iter().filter(|d| only.map_or(d.enabled, |o| o == d.id)).cloned().collect();
        if enabled.is_empty() {
            self.issue = Some("Add a destination in Outputs to go live.".into());
            cx.notify();
            return;
        }
        self.flush();
        // widgets' placeholders (samples shown while setting them up) don't go on air
        if let Some(w) = &self.widgets {
            w.clear_placeholders();
        }
        // Integrated loudness covers this show (a destination added to a show on air doesn't
        // start it over).
        if !runtime().any_stream_running() {
            lightair_host::loudness::reset_stream_loudness();
        }
        let together = crate::prefs::load_from(&crate::prefs::path()).start_together;
        if only.is_none() && enabled.len() > 1 && !together {
            self.sequence =
                Some(StartSequence { queue: enabled.iter().map(|d| d.id).collect(), current: None, failure: None });
            self.advance_sequence(cx);
            // a quick timer, so the next one follows as soon as this one is up
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                    let Ok(done) = this.update(cx, |s, cx| s.advance_sequence(cx)) else { break };
                    if done {
                        break;
                    }
                }
            })
            .detach();
        } else {
            for d in enabled {
                if let Err(reason) = self.start_one(&d, &workspace) {
                    self.issue = Some(reason.into());
                }
            }
        }
        cx.notify();
    }

    /// Posts one destination's start to the engine. Err: why it couldn't even be tried. A key
    /// that comes through the account is fetched in the background (the state says Starting
    /// meanwhile, and Failed with the reason if it can't be had).
    fn start_one(&mut self, d: &lightair_model::Destination, workspace: &Workspace) -> Result<(), String> {
        // Automatic on Twitch: the nearest ingest, picked now (measured ahead in the background,
        // so this rarely waits)
        let resolved = if crate::platforms::is_auto(&d.server) {
            let mut r = d.clone();
            r.server = crate::platforms::resolve_twitch_auto().url;
            r
        } else {
            d.clone()
        };
        let d = &resolved;
        // its own tries and delay, else the workspace's
        let reconnect = d.options.reconnect.unwrap_or(workspace.outputs.reconnect);
        let net = stream_net(d, &lightair_platform::net::interfaces())?;
        // how its server is looked up (encrypted DNS): its own choice, else the app's
        let dns = d.options.network.dns.clone();
        lightair_live::dns::set_for_host(&crate::platforms::host_of(&d.server), dns.clone());
        let mut cfg = StreamConfig {
            net,
            id: d.id,
            server: d.server.clone(),
            key: String::new(),
            encoders: crate::encoding::for_stream(&self.engine.capabilities.encoders, workspace, d),
            reconnect: Some((reconnect.retries, reconnect.delay_s)),
            // Twitch's VOD track
            vod_mix: d
                .vod_mix
                .filter(|_| crate::platforms::takes_vod_track(d))
                .and_then(|m| crate::encoding::output_mix(workspace, m)),
        };
        let (canvas, id) = (d.canvas, d.id);
        let engine = self.engine.clone();
        // Enhanced Broadcasting (Twitch, Dual Format): the platform's plan first, off this thread
        let enhanced = crate::enhanced::request(d, workspace, &self.engine.capabilities.encoders);
        let launch = move |engine: &Arc<Engine>, cfg: StreamConfig| {
            if let Some(req) = enhanced.clone() {
                let engine = engine.clone();
                std::thread::spawn(move || crate::enhanced::go(engine, cfg, req, canvas));
                return;
            }
            engine.post(move |s| {
                let video = canvas.and_then(|f| s.reconciler.canvas_video(f));
                if let Err(e) = s.outputs.start_stream(&cfg, video) {
                    tracing::error!(%e, "stream failed to start");
                    lightair_host::outputs::mark_failed(OutputKey::Stream(id), &e);
                }
            });
        };
        lightair_host::outputs::mark_starting(OutputKey::Stream(id));
        if crate::keys::takes_account_key(d) {
            // the platform answers slowly: not on the main thread
            let (dest, title) = (d.clone(), format!("{} · {}", d.name, chrono::Local::now().format("%-d %b")));
            std::thread::spawn(move || match crate::keys::resolve(&dest, &title) {
                Ok(r) => {
                    cfg.key = r.key;
                    if let Some(server) = r.server {
                        lightair_live::dns::set_for_host(&crate::platforms::host_of(&server), dns);
                        cfg.server = server;
                    }
                    launch(&engine, cfg);
                }
                Err(e) => lightair_host::outputs::mark_failed(OutputKey::Stream(id), &e),
            });
        } else {
            cfg.key = crate::secrets::stream_key(id).ok_or_else(|| format!("No stream key saved for {}.", d.name))?;
            launch(&engine, cfg);
        }
        Ok(())
    }

    /// Moves an ordered start along: starts the next destination once the current one is on
    /// air, and stops to ask when one fails. True when there's nothing left to do.
    pub fn advance_sequence(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(seq) = &mut self.sequence else { return true };
        if seq.failure.is_some() {
            return false;
        }
        let name_of = |ws: &Workspace, id: Id| {
            ws.outputs.destinations.iter().find(|d| d.id == id).map(|d| d.name.clone()).unwrap_or_default()
        };
        if let Some((id, began)) = seq.current {
            let state = runtime().get(OutputKey::Stream(id)).state;
            let fail = match check_start(&state, began.elapsed()) {
                StartCheck::Waiting => return false,
                StartCheck::Up => {
                    seq.current = None;
                    None
                }
                StartCheck::Failed(reason) => Some(reason),
            };
            if let Some(reason) = fail {
                let name = name_of(self.workspace(), id);
                if let Some(seq) = &mut self.sequence {
                    seq.current = None;
                    seq.failure = Some(StartFailure { id, name, reason });
                }
                // (one still trying to connect is let go)
                self.engine.post(move |s| s.outputs.stop_stream(id));
                cx.notify();
                return false;
            }
        }
        let Some(next) = self.sequence.as_mut().and_then(|s| s.queue.pop_front()) else {
            self.sequence = None;
            cx.notify();
            return true;
        };
        let workspace = self.workspace().clone();
        // one removed while the sequence ran: on to the next
        if let Some(d) = workspace.outputs.destinations.iter().find(|d| d.id == next).cloned() {
            match self.start_one(&d, &workspace) {
                Ok(()) => {
                    if let Some(seq) = &mut self.sequence {
                        seq.current = Some((next, std::time::Instant::now()));
                    }
                }
                Err(reason) => {
                    if let Some(seq) = &mut self.sequence {
                        seq.failure = Some(StartFailure { id: next, name: d.name, reason });
                    }
                }
            }
        }
        cx.notify();
        false
    }

    /// The user's answer to a destination that didn't start.
    pub fn answer_start_failure(&mut self, choice: StartChoice, cx: &mut Context<Self>) {
        let Some(seq) = &mut self.sequence else { return };
        let Some(failure) = seq.failure.take() else { return };
        match choice {
            StartChoice::Continue => {}
            StartChoice::Retry => seq.queue.push_front(failure.id),
            StartChoice::StopAll => {
                self.sequence = None;
                self.end_stream(cx);
                return;
            }
        }
        self.advance_sequence(cx);
        // (the quick timer is still running unless the sequence had ended)
        cx.notify();
    }

    /// Starts one destination (while others are live, or alone), without touching the rest.
    pub fn start_destination(&mut self, id: Id, cx: &mut Context<Self>) {
        self.go_live_to(Some(id), cx);
    }

    /// Stops one destination; the others carry on (a shared encoder stays while one still uses it).
    pub fn stop_destination(&mut self, id: Id, cx: &mut Context<Self>) {
        crate::keys::finish(id);
        self.engine.post(move |s| s.outputs.stop_stream(id));
        cx.notify();
    }

    /// Ends a delayed destination now instead of letting its delay drain.
    pub fn force_stop_destination(&mut self, id: Id, cx: &mut Context<Self>) {
        self.engine.post(move |s| s.outputs.force_stop_stream(id));
        cx.notify();
    }

    /// Stops a destination and starts it again once it has stopped (a fresh connection).
    pub fn restart_destination(&mut self, id: Id, cx: &mut Context<Self>) {
        crate::keys::finish(id);
        self.engine.post(move |s| s.outputs.stop_stream(id));
        self.restart.push(id);
        cx.notify();
    }

    pub fn end_stream(&mut self, cx: &mut Context<Self>) {
        // ending while destinations are still coming up stops the sequence too
        self.sequence = None;
        for d in &self.workspace().outputs.destinations {
            crate::keys::finish(d.id);
        }
        self.engine.post(|s| s.outputs.stop_all_streams());
        cx.notify();
    }

    /// Starts the destinations asked to restart whose old connection has ended.
    fn run_restarts(&mut self, cx: &mut Context<Self>) {
        let ready: Vec<Id> = self
            .restart
            .iter()
            .copied()
            .filter(|id| !runtime().get(OutputKey::Stream(*id)).state.is_running())
            .collect();
        self.restart.retain(|id| !ready.contains(id));
        for id in ready {
            self.start_destination(id, cx);
        }
    }

    pub fn refresh_stats(&mut self, cx: &mut Context<Self>) {
        self.engine.post(|s| {
            s.outputs.sample();
            s.reconciler.cleanup();
        });
        self.run_restarts(cx);
        self.announce_clips();
        self.tell_failures(cx);
        self.track_recording();
        self.watch_recording(cx);
        self.track_studio_take();
        self.take_made_stills();
        let stats = lightair_host::read_stats();
        self.recent_lagged = stats.lagged_frames.saturating_sub(self.stats.lagged_frames);
        self.stats = stats;
        self.sample_mics();
        cx.emit(StatsRead);
    }

    /// Whether anything the window shows changed since the last time this was asked (the 1 Hz tick
    /// redraws the window only then): an output starting, stopping or failing, a message, a clip,
    /// the workspace. Live numbers (time, bytes, dropped frames) aren't in it: the views showing
    /// them redraw at their own pace while something runs (the window's, the Outputs panel's),
    /// so a live studio doesn't redraw everything that watches it every second.
    pub fn ui_changed(&mut self) -> bool {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.outputs_seen().hash(&mut h);
        (&self.issue, &self.last_clip, self.replays.len(), self.library_version).hash(&mut h);
        let seen = h.finish();
        std::mem::replace(&mut self.ui_seen, seen) != seen
    }

    /// What the outputs show now, in one number (it changes when they do): each output's state,
    /// pause, clips, markers and files, the workspace, the Studio take, a recording on its way
    /// into the Library and a go-live sequence. Panels that show outputs draw again only when it
    /// changed.
    pub fn outputs_seen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut keys = vec![OutputKey::VirtualCamera];
        keys.extend(
            self.workspace().canvases.iter().flat_map(|c| [OutputKey::Clips(c.id), OutputKey::Recording(c.id)]),
        );
        keys.extend(self.workspace().outputs.destinations.iter().map(|d| OutputKey::Stream(d.id)));
        for key in keys {
            let s = runtime().get(key);
            (format!("{:?}", s.state), s.paused, s.saved_clips, s.markers, s.files, &s.path).hash(&mut h);
        }
        self.workspace_changes().hash(&mut h);
        let take = self.studio_take.as_ref().map(|t| (t.stopping, t.paused()));
        (take, self.pending.is_some(), self.sequence.is_some(), self.starting.is_some(), self.ending.is_some()).hash(&mut h);
        h.finish()
    }

    fn mic_tracks(&self) -> Vec<(Id, String)> {
        let p = self.workspace();
        p.tracks
            .iter()
            .filter(|t| p.sources.get(&t.source).is_some_and(|i| lightair_model::kinds::is_mic(&i.kind)))
            .map(|t| (t.id, t.name.clone()))
            .collect()
    }

    fn sample_mics(&mut self) {
        let mics = self.mic_tracks();
        self.mic_history.retain(|id, _| mics.iter().any(|(m, _)| m == id));
        for (id, _) in mics {
            let Some(cell) = lightair_host::meters::meters().get(id) else { continue };
            let h = self.mic_history.entry(id).or_default();
            h.push_back(cell.take_window_peak());
            while h.len() > 10 {
                h.pop_front();
            }
        }
    }

    /// ⇧⌘M: mutes every microphone, or unmutes them all if they're all muted already.
    pub fn toggle_mics(&mut self, cx: &mut Context<Self>) {
        let mics = self.mic_tracks();
        if mics.is_empty() {
            return;
        }
        let p = self.workspace().clone();
        let all_muted = mics.iter().all(|(id, _)| p.tracks.iter().any(|t| t.id == *id && t.muted));
        let commands = mics.iter().map(|(id, _)| Command::SetTrackMuted { track: *id, muted: !all_muted }).collect();
        let label = if all_muted { "Unmute microphones" } else { "Mute microphones" };
        if self.execute(Command::Batch { label: label.into(), commands }, cx).is_ok() {
            self.issue = Some(if all_muted { "Microphones on" } else { "Microphones muted" }.into());
        }
    }

    /// What the Go Live review checks. `has_key` is looked up once by the caller (Keychain).
    pub fn preflight_facts(&self, has_key: &HashMap<Id, bool>, record_too: bool) -> crate::preflight::Facts {
        let p = self.workspace();
        let enabled: Vec<_> = p.outputs.destinations.iter().filter(|d| d.enabled).collect();
        let encoders = default_encoders(&self.engine.capabilities.encoders, p.outputs.stream_bitrate_kbps, true);
        let encoder_ok = self.engine.capabilities.encoders.contains(&encoders.video_encoder);
        // Identical settings share an encoder: one per distinct canvas.
        let mut canvases: Vec<_> = enabled.iter().map(|d| d.canvas).collect();
        canvases.sort_by_key(|f| f.map(|id| id.to_string()));
        canvases.dedup();
        let target_fps = p.primary_canvas().fps_num as f64 / p.primary_canvas().fps_den.max(1) as f64;
        crate::preflight::Facts {
            destinations: p
                .outputs
                .destinations
                .iter()
                .map(|d| crate::preflight::Destination {
                    name: d.name.clone(),
                    enabled: d.enabled,
                    has_key: has_key.get(&d.id).copied().unwrap_or(false),
                })
                .collect(),
            encoder: encoder_ok.then(|| match encoders.video_encoder.as_str() {
                id if lightair_host::outputs::is_software(id) => "Software H.264".to_string(),
                id => format!("{} H.264", lightair_host::outputs::encoder_maker(id)),
            }),
            encoders: canvases.len() as u32,
            video_kbps: encoders.video_bitrate_kbps,
            audio_kbps: encoders.audio_bitrate_kbps,
            lagged_recent: self.recent_lagged,
            fps: self.stats.active_fps,
            target_fps,
            mics: self
                .mic_tracks()
                .into_iter()
                .filter_map(|(id, name)| self.mic_history.get(&id).map(|h| (name, h.iter().copied().collect())))
                .collect(),
            record_too,
            free_gb: free_gb(&self.recording_folder()),
        }
    }

    fn push(&self, before: Arc<Workspace>, after: Arc<Workspace>) {
        let patches = diff(&before, &after);
        if patches.is_empty() {
            return;
        }
        self.engine.post(move |s| s.reconciler.apply(&after, &patches));
    }

    fn rebuild_engine(&self) {
        let workspace = self.doc.workspace().clone();
        let empty = Arc::new(workspace.empty_like());
        self.push(empty, workspace);
    }

    /// Every selected object, the Inspector's first.
    pub fn selection(&self) -> Vec<Id> {
        self.selected_object.into_iter().chain(self.also_selected.iter().copied()).collect()
    }

    /// Selects a scene for editing: the Inspector shows the scene (no object or mixer strip).
    pub fn select_scene(&mut self, scene: Id) {
        self.selected_scene = Some(scene);
        self.selected_object = None;
        self.also_selected.clear();
        self.selected_track = None;
    }

    /// Selects a mixer track for the Inspector (and clears the object selection).
    pub fn select_track(&mut self, track: Option<Id>) {
        self.selected_track = track;
        if track.is_some() {
            self.selected_object = None;
            self.also_selected.clear();
        }
    }

    /// ⇧-click: add a object to the selection, or studio_take it out.
    /// Adds a object to the selection (kept if it's there).
    pub fn add_selected(&mut self, object: Id) {
        if self.selected_object == Some(object) || self.also_selected.contains(&object) {
            return;
        }
        if self.selected_object.is_none() {
            self.selected_object = Some(object);
        } else {
            self.also_selected.push(object);
        }
    }

    pub fn toggle_selected(&mut self, object: Id) {
        if self.selected_object == Some(object) {
            self.selected_object = (!self.also_selected.is_empty()).then(|| self.also_selected.remove(0));
        } else if let Some(i) = self.also_selected.iter().position(|l| *l == object) {
            self.also_selected.remove(i);
        } else if self.selected_object.is_none() {
            self.selected_object = Some(object);
        } else {
            self.also_selected.push(object);
        }
    }

    fn fix_selection(&mut self) {
        let p = self.doc.workspace();
        // a mixer strip: a track, bus, mix or the master
        if self.selected_track.is_some_and(|t| lightair_model::MixerStrip::find(p, t).is_none()) {
            self.selected_track = None;
        }
        if self.selected_scene.is_none_or(|s| p.scene(s).is_none()) {
            self.selected_scene = p.program.or(p.scenes.first().map(|s| s.id));
        }
        if let (Some(scene), Some(object)) = (self.selected_scene, self.selected_object)
            && p.scene(scene).is_none_or(|s| s.object(object).is_none())
        {
            self.selected_object = self.also_selected.first().copied();
        }
        let scene = self.selected_scene.and_then(|s| p.scene(s));
        let primary = self.selected_object;
        self.also_selected.retain(|l| Some(*l) != primary && scene.is_some_and(|s| s.object(*l).is_some()));
        if self.selected_object.is_none() {
            self.also_selected.clear();
        }
    }
}

/// Free space on the volume holding `path` (or its nearest existing parent), in GB.
/// The free space where recordings go, in GB (a disk query: kept, looked at again every 10
/// seconds; the Go Live sheet reads it as it draws).
fn free_gb(path: &std::path::Path) -> Option<f64> {
    static FREE: crate::slow::SlowMap<std::path::PathBuf, Option<f64>> =
        crate::slow::SlowMap::new(std::time::Duration::from_secs(10), |p| {
            lightair_platform::files::free_bytes(p).map(|b| b as f64 / 1e9)
        });
    FREE.get(&path.to_path_buf())
}

/// The virtual cameras Lightair sends to, by their device ids, and what apps call them: its own
/// (macOS: modules/lightair-virtual-camera, inside Lightair.app).
const VIRTUAL_CAMERAS: [&str; 1] = ["2DF109AC-DE07-42DF-A0D7-098033FFE986"];

/// Whether a camera's unique id is Lightair's own virtual camera.
pub fn is_virtual_camera(uid: &str) -> bool {
    VIRTUAL_CAMERAS.iter().any(|v| uid.eq_ignore_ascii_case(v))
}
pub const VIRTUAL_CAMERA_NAMES: [&str; 2] = ["Lightair Virtual Camera", "OBS Virtual Camera"];

fn virtual_camera_name() -> &'static str {
    lightair_host::vcam::camera().unwrap_or(lightair_host::vcam::Camera::Lightair).name()
}

/// `command`, and when it removes the last object showing a web page, the page's mixer track
/// and the page too (one undo step): a page nobody sees shouldn't keep playing on air.
fn with_page_cleanup(before: &lightair_model::Workspace, command: Command) -> Command {
    fn removes(c: &Command) -> bool {
        match c {
            Command::RemoveObject { .. } | Command::RemoveScene { .. } => true,
            Command::Batch { commands, .. } => commands.iter().any(removes),
            _ => false,
        }
    }
    if !removes(&command) {
        return command;
    }
    let mut after = before.clone();
    if command.apply(&mut after).is_err() {
        return command;
    }
    let mut extra = vec![];
    for (id, source) in &before.sources {
        let gone = before.objects_using(*id).next().is_some() && after.objects_using(*id).next().is_none();
        if source.kind != lightair_host::web::KIND || !gone || !after.sources.contains_key(id) {
            continue;
        }
        extra.extend(after.tracks.iter().filter(|t| t.source == *id).map(|t| Command::RemoveTrack { track: t.id }));
        extra.push(Command::RemoveSource { source: *id });
    }
    if extra.is_empty() {
        return command;
    }
    let label = command.label();
    let mut commands = vec![command];
    commands.extend(extra);
    Command::Batch { label, commands }
}

#[cfg(test)]
mod page_cleanup {
    use super::*;
    use lightair_model::{Document, Layout, Object, Scene, Source, Track, Workspace};

    /// Deleting the only object showing a web page takes its track and the page with it (one
    /// undo step); a page still shown elsewhere, or a microphone's track, stays.
    #[test]
    fn deleting_a_pages_last_object_removes_its_track() {
        let mut doc = Document::new(Workspace::new("Pages"));
        let f = doc.workspace().primary_canvas().id;
        let page = Source::new("Page", lightair_host::web::KIND, serde_json::json!({"url": "https://example.com"}));
        let (pid, track) = (page.id, Track::new("Page", page.id));
        let mut a = Scene::new("A");
        let mut b = Scene::new("B");
        let (oa, ob) = (
            Object::new("Page", pid, [(f, Layout::boxed(0.0, 0.0, 10.0, 10.0))]),
            Object::new("Page", pid, [(f, Layout::boxed(0.0, 0.0, 10.0, 10.0))]),
        );
        let (oa_id, ob_id, a_id, b_id) = (oa.id, ob.id, a.id, b.id);
        a.objects.push(oa);
        b.objects.push(ob);
        for cmd in [
            Command::AddSource { source: page },
            Command::AddScene { scene: a, index: None },
            Command::AddScene { scene: b, index: None },
            Command::AddTrack { track, index: None },
        ] {
            doc.apply(&cmd).unwrap();
        }
        // still shown in B: nothing more
        let first = with_page_cleanup(doc.workspace(), Command::RemoveObject { scene: a_id, object: oa_id });
        assert!(matches!(first, Command::RemoveObject { .. }));
        doc.apply(&first).unwrap();
        // the last one: the track and the page go too
        let last = with_page_cleanup(doc.workspace(), Command::RemoveObject { scene: b_id, object: ob_id });
        doc.apply(&last).unwrap();
        assert!(doc.workspace().tracks.is_empty(), "its track is gone");
        assert!(!doc.workspace().sources.contains_key(&pid), "the page is gone");
        doc.undo().unwrap();
        assert_eq!(doc.workspace().tracks.len(), 1, "one undo brings both back");
        assert!(doc.workspace().sources.contains_key(&pid));
    }
}

#[cfg(test)]
mod start_sequence_tests {
    use super::{StartCheck, check_start};
    use lightair_host::outputs::OutputState;
    use std::time::{Duration, Instant};

    #[test]
    fn a_destination_is_up_failed_or_still_waiting() {
        let secs = Duration::from_secs;
        assert_eq!(check_start(&OutputState::Starting, secs(2)), StartCheck::Waiting);
        assert_eq!(check_start(&OutputState::Active { since: Instant::now() }, secs(1)), StartCheck::Up);
        assert_eq!(
            check_start(&OutputState::Failed("The server rejected the stream key.".into()), secs(1)),
            StartCheck::Failed("The server rejected the stream key.".into())
        );
        assert!(matches!(check_start(&OutputState::Idle, secs(1)), StartCheck::Failed(_)), "stopped without coming up");
        assert!(matches!(check_start(&OutputState::Starting, secs(16)), StartCheck::Failed(_)), "too slow");
        assert_eq!(check_start(&OutputState::Starting, secs(14)), StartCheck::Waiting);
    }
}

#[cfg(test)]
mod stream_net_tests {
    use super::stream_net;
    use lightair_model::{Destination, IpFamily, StreamDelay};
    use lightair_platform::net::Interface;

    fn dest(server: &str) -> Destination {
        Destination {
            id: lightair_model::Id::new(),
            name: "Kick".into(),
            server: server.into(),
            enabled: true,
            canvas: None,
            platform: None,
            encoding: None,
            audio_mix: None,
            vod_mix: None,
            chat: None,
            options: Default::default(),
        }
    }

    fn iface(name: &str, ip: &str) -> Interface {
        Interface { name: name.into(), address: ip.parse().unwrap() }
    }

    #[test]
    fn a_destination_binds_to_its_connection_by_name() {
        let list = [iface("en0", "192.168.1.20"), iface("en5", "10.0.0.7")];
        let mut d = dest("rtmps://example.com/live");
        assert_eq!(stream_net(&d, &list).unwrap().bind_ip, None, "the system's choice");
        d.options.network.interface = Some("en5".into());
        assert_eq!(stream_net(&d, &list).unwrap().bind_ip.as_deref(), Some("10.0.0.7"));
        d.options.network.interface = Some("en7".into());
        assert!(stream_net(&d, &list).unwrap_err().contains("isn't connected"), "the cable is out");
    }

    #[test]
    fn other_protocols_say_they_cannot_choose() {
        let mut d = dest("srt://example.com:9000");
        d.options.network.ip_family = IpFamily::V6;
        assert!(stream_net(&d, &[]).is_err(), "only RTMP and RTMPS can choose a network");
    }

    #[test]
    fn a_delay_carries_its_cutoff_choice() {
        let mut d = dest("rtmp://example.com/live");
        d.options.delay = Some(StreamDelay { seconds: 30, preserve_cutoff: true });
        assert_eq!(stream_net(&d, &[]).unwrap().delay, Some((30, true)));
        d.options.delay = Some(StreamDelay { seconds: 0, preserve_cutoff: true });
        assert_eq!(stream_net(&d, &[]).unwrap().delay, None, "zero seconds is no delay");
    }
}

/// A sound file of a recording: its path, whose sound it is, and an unbaked file's strip settings.
type NamedFile = (std::path::PathBuf, String, Option<serde_json::Value>);

/// An unbaked file's strip settings with each plugin's state read from its running instance
/// (main thread), so the file carries the plugin as it sounded.
fn fresh_plugin_states(strip: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let mut strip = strip?;
    if let Some(effects) = strip.get_mut("effects").and_then(serde_json::Value::as_array_mut) {
        for e in effects.iter_mut().filter(|e| e["kind"] == "audio.plugin") {
            let Ok(id) = serde_json::from_value::<lightair_model::Id>(e["id"].clone()) else { continue };
            if let Some(state) = lightair_host::plugins::take_state(id)
                && let Some(settings) = e.get_mut("settings").and_then(serde_json::Value::as_object_mut)
            {
                settings.insert("state".into(), serde_json::Value::String(state));
            }
        }
    }
    Some(strip)
}

/// `value` written to `path` whole (through a file beside it, so one cut short leaves the last).
fn write_json(path: &Path, value: &serde_json::Value) -> std::io::Result<()> {
    let part = path.with_extension("tmp");
    std::fs::write(&part, serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?)?;
    std::fs::rename(part, path)
}

/// Adds `files` to `item`, those it doesn't have.
fn add_files(item: &mut Item, files: Vec<ItemFile>) {
    for f in files {
        if !item.files.iter().any(|x| x.path == f.path) {
            item.files.push(f);
        }
    }
}

/// The workspace's raw recordings that ended with Lightair, made whole as far as they got.
fn finish_cut_short(workspace: &Path) {
    let n = recordings::finish_cut_short(workspace);
    if n > 0 {
        tracing::warn!(n, "raw recordings cut short: made whole as far as they got");
    }
}

/// A take's videos and the overlays' places in the ones they share, as its Library entry lists
/// them.
fn track_files(tracks: &[lightair_host::studio_take::Track]) -> Vec<ItemFile> {
    let mut out: Vec<ItemFile> = Vec::new();
    for t in tracks {
        out.push(ItemFile { track: Some(t.name.clone()), ..ItemFile::new(t.file.clone()) });
        if let Some(s) = &t.shared
            && !out.iter().any(|f| f.path == s.sheet)
        {
            out.push(ItemFile::new(s.sheet.clone()));
        }
    }
    out
}

/// How a widget is kept as data in a raw take.
struct WidgetData {
    /// Its id in the widget server.
    id: String,
    drawn: lightair_widgets::take::Drawn,
    size: (u32, u32),
    /// Its picture effects, which the Editor draws again on its clip.
    effects: serde_json::Value,
}

/// A widget's folder in a take.
fn widget_folder(source: Id) -> String {
    format!("{}/{source}", lightair_widgets::take::FOLDER)
}

/// How `source`'s widget is kept as data, or why only its picture can be, in plain words;
/// `None`: not a widget.
fn widget_data(source: &lightair_model::Source) -> Option<Result<WidgetData, String>> {
    use lightair_widgets::take::Drawn;
    let widget = lightair_widgets::Instance::from_settings(&source.settings)?;
    if let Err(why) = widget.kept_as_data() {
        return Some(Err(why));
    }
    // (sounds' effects are the mixer's)
    let other = source.effects.iter().find(|e| e.enabled && !e.kind.starts_with("audio.") && !e.kind.starts_with("fx."));
    if let Some(e) = other {
        return Some(Err(format!("it has an effect the Editor can't draw on it again ({})", e.kind)));
    }
    #[cfg(any(target_os = "macos", windows))]
    let native = lightair_preview::draws_widget(source);
    #[cfg(not(any(target_os = "macos", windows)))]
    let native = false;
    let side = |k: &str, d: u64| source.settings[k].as_u64().unwrap_or(d) as u32;
    Some(Ok(WidgetData {
        id: widget.id,
        // (each at the size it's drawn on air)
        size: if native {
            (side("width", 800).clamp(16, 2048), side("height", 600).clamp(16, 2048))
        } else {
            (side("width", 1920).clamp(16, 7680), side("height", 1080).clamp(16, 7680))
        },
        drawn: if native { Drawn::Native } else { Drawn::Page },
        effects: lightair_host::studio_take::effects_of(source),
    }))
}

/// The sources a raw take keeps now, each once with its object's name: what's on air, and what the
/// privacy cut's slate shows.
fn take_showing(
    workspace: &Workspace,
    cuts: &lightair_store::privacy_cuts::CutsRecorder,
) -> Vec<(std::sync::Arc<lightair_model::Source>, String)> {
    let mut out = lightair_store::raw_timeline::showing(workspace);
    let slate = cuts.slate().map(|s| lightair_store::privacy_cuts::CutsRecorder::showing(workspace, s));
    for (source, name) in slate.into_iter().flatten() {
        if !out.iter().any(|(s, _)| s.id == source.id) {
            out.push((source, name));
        }
    }
    out
}

/// The sources on air (and in the privacy cut's slate) whose pictures a raw take records (each with its object's name and its
/// box's size, for when the compositor hasn't drawn it yet).
fn take_wants(
    workspace: &Workspace,
    timeline: &lightair_store::raw_timeline::TimelineRecorder,
    cuts: &lightair_store::privacy_cuts::CutsRecorder,
) -> Vec<lightair_host::studio_take::Want> {
    let mut showing = timeline.recorded_showing();
    let slate = cuts.recorded_showing().into_iter().filter(|s| !showing.iter().any(|x| x.0 == s.0)).collect::<Vec<_>>();
    showing.extend(slate);
    let mut out: Vec<lightair_host::studio_take::Want> = showing
        .into_iter()
        .filter_map(|(id, name, size)| {
            let source = workspace.sources.get(&id)?;
            Some(lightair_host::studio_take::Want { source: (**source).clone(), name, size: Some(size) })
        })
        .collect();
    // (test copies, to compare: the picture of the widgets kept as data too)
    if crate::secrets::hook_var("LIGHTAIR_TAKE_BOTH").is_some() {
        for (source, name) in lightair_store::raw_timeline::showing(workspace) {
            if source.settings["widget"].is_object() && !out.iter().any(|w| w.source.id == source.id) {
                out.push(lightair_host::studio_take::Want { source: (*source).clone(), name, size: None });
            }
        }
    }
    out
}

/// The show's remote guests, for a recording to keep: their key (their source's id), name and
/// colour (their strip's, else their badge's).
fn show_guests(workspace: &lightair_model::Workspace) -> Vec<(String, String, u32)> {
    workspace
        .sources
        .values()
        .filter(|s| s.kind == lightair_host::guests::KIND)
        .map(|s| {
            let strip = workspace.tracks.iter().find(|k| k.source == s.id).and_then(|k| k.color);
            (s.id.to_string(), lightair_model::secrets::name(&s.name), strip.unwrap_or_else(|| lightair_render::guests::colour_for(&s.name)))
        })
        .collect()
}

/// Whose sound as heard on the call the strip named `name` (as a recording keeps it) is (a guest's
/// key), if a guest's.
fn guest_strip(workspace: &lightair_model::Workspace, guests: &[(String, String, u32)], name: &str) -> Option<String> {
    workspace
        .tracks
        .iter()
        .find(|k| lightair_model::secrets::name(&k.name) == name && guests.iter().any(|g| g.0 == k.source.to_string()))
        .map(|k| k.source.to_string())
}
