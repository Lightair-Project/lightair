//! The finished look: what a quick recording wears without the Editor being opened (backdrop,
//! padding, corners, shadow, how it zooms and shows the pointer, the camera's edge), put on its
//! project by [`Style::put_on`]. The same project is made into the video and opened by Edit.
//!
//! **It's the look used last**, in a file of its own (`quick-look.json`). It's taken from the Editor
//! ([`edited`]) the moment a change there changes it: in a project that Edit made, any change, undo or
//! redo after which its backdrop, padding, corners, shadow, zoom and pointer settings or its camera's
//! shape and edge aren't what they were. Opening an older recording, or only cutting one, takes
//! nothing. A recording keeps the look it was made with (`quick.json` in its folder), so making it
//! again looks the same.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use gpui_kit::App;
use lightair_model::{Id, ScreenZoomPointer};
use lightair_render::edit::{CanvasFeel, Focus, Look};
use lightair_render::exporter::ExportSettings;
use lightair_render::sequence::{
    Background, Canvas, Clip, Gradient, GradientKind, Media, Project, SeqMut, SeqRef, Sequence, TrackKind, Transform,
};
use serde::{Deserialize, Serialize};

use super::after::Mark;
use super::global;

/// In a project Edit made: the recording's folder.
const OF: &str = "quick_recording";
/// The camera's corners from here on are a circle's.
const ROUND: f32 = 0.45;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    /// Behind it all, over the whole canvas.
    pub backdrop: Option<Background>,
    /// The room around the screen (a share of the canvas's height, or of a narrow picture's width),
    /// its corners and its shadow.
    pub frame: Look,
    /// How it zooms and shows the pointer, clicks and keys.
    pub screen: ScreenZoomPointer,
    /// How the zooms move and blur, when that isn't the usual.
    pub feel: Option<CanvasFeel>,
    /// The camera's edge: its colour, and its width as a share of the camera's height.
    pub ring: Option<(u32, f32)>,
}

impl Default for Style {
    /// The very first: the boards'.
    fn default() -> Self {
        let stops = vec![(0.0, 0x5B6CF0), (0.55, 0x9B62D8), (1.0, 0xF58F8B)];
        Style {
            backdrop: Some(Background::Gradient {
                gradient: Gradient { kind: GradientKind::Linear, angle: 135.0, stops },
            }),
            frame: Look { padding: 0.08, radius: 0.02, shadow: 0.5, ..Look::default() },
            screen: ScreenZoomPointer::default(),
            feel: None,
            ring: Some((0xFFFFFF, 0.018)),
        }
    }
}

fn file() -> PathBuf {
    lightair_platform::paths::data_dir().join("quick-look.json")
}

/// The look a quick recording in `folder` is to wear; `None` for any other recording.
pub fn dress_of(folder: &Path) -> Option<Style> {
    Mark::read(folder).map(|m| m.style.unwrap_or_default())
}

/// Where a take's screen is.
struct Placed {
    clip: Clip,
    medium: Media,
    /// Its picture's width to its height.
    aspect: f32,
    /// Its box, in the canvas's pixels.
    size: (f32, f32),
    /// It covers the canvas.
    whole: bool,
}

/// The size `medium` is drawn at before it's placed: fitted to the canvas.
fn fitted(medium: &Media, canvas: (u32, u32)) -> (f32, f32) {
    let (w, h) = (canvas.0 as f32, canvas.1 as f32);
    let (mw, mh) = (medium.width.max(1) as f32, medium.height.max(1) as f32);
    let k = (w / mw).min(h / mh);
    (mw * k, mh * k)
}

/// Every clip a recording has on the canvas: on its tracks, and in the scene it opens as.
fn clips<'a>(seq: &'a Sequence, scenes: &'a [Canvas]) -> impl Iterator<Item = &'a Clip> + 'a {
    let on = move || seq.tracks.iter().flat_map(|t| &t.clips);
    let inside = on().filter(|c| c.is_scene()).filter_map(move |c| scenes.iter().find(|k| Some(k.id) == c.compound));
    on().chain(inside.flat_map(|k| &k.sequence.tracks).flat_map(|t| &t.clips))
}

fn screen_of(media: &[Media], seq: &Sequence, scenes: &[Canvas]) -> Option<Placed> {
    let clips = clips(seq, scenes).filter(|c| c.content.is_none());
    let (clip, medium) =
        clips.filter_map(|c| Some((c, media.iter().find(|m| m.id == c.media)?))).find(|(_, m)| m.screen.is_some())?;
    let base = fitted(medium, seq.size);
    let size = (base.0 * clip.transform.scale, base.1 * clip.transform.scale);
    let near = |a: f32, b: u32| a > b as f32 - 3.0;
    let whole = near(size.0, seq.size.0) && near(size.1, seq.size.1);
    let aspect = medium.width.max(1) as f32 / medium.height.max(1) as f32;
    Some(Placed { clip: clip.clone(), medium: medium.clone(), aspect, size, whole })
}

/// How much of a picture `aspect` wide to its height is left inside a card with `room` (a share of its
/// height) on every side.
fn left(aspect: f32, room: f32) -> f32 {
    (1.0 - 2.0 * room).min(1.0 - 2.0 * room / aspect.max(0.01)).max(0.1)
}

/// The takes' cameras among the clips.
fn cameras<'a>(screen: &'a Placed, seq: &'a Sequence, scenes: &'a [Canvas]) -> impl Iterator<Item = &'a Clip> + 'a {
    let named = screen.medium.screen.iter().flat_map(|s| &s.cameras).map(|c| c.0).collect::<Vec<Id>>();
    clips(seq, scenes).filter(move |c| c.object.is_some_and(|o| named.contains(&o)))
}

/// How high a camera's picture is drawn (canvas pixels).
fn height_of(clip: &Clip, media: &[Media], canvas: (u32, u32)) -> f32 {
    let Some(m) = media.iter().find(|m| m.id == clip.media) else { return 0.0 };
    fitted(m, canvas).1 * clip.transform.scale * (1.0 - clip.crop.1 - clip.crop.3).max(0.0)
}

impl Style {
    /// The one used last.
    pub fn kept() -> Style {
        std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn keep(&self) {
        let write = || -> std::io::Result<()> {
            let path = file();
            let part = path.with_extension("part");
            std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(part, path)
        };
        if let Err(e) = write() {
            tracing::warn!(%e, "quick record: the look couldn't be kept");
        }
    }

    /// Puts it on a quick recording just placed on an empty canvas.
    ///
    /// A picture that fills the canvas is drawn smaller inside it, the backdrop around it. One in the
    /// middle of its display's canvas (it was recorded with a camera) keeps its own size, smaller only
    /// where it wouldn't leave the padding free; the backdrop is the canvas's own. The camera stays where
    /// it was put, and the zooms keep looking at what they looked at.
    pub fn put_on(&self, s: &mut SeqMut) {
        let Some(at) = screen_of(s.media, s.seq, &s.compounds) else { return };
        // what each zoom looks at, on the screen
        let looks: Vec<Option<(f32, f32)>> = (s.seq.zooms.iter())
            .map(|z| match z.focus {
                Focus::Point { x, y } => Some(view(s).point_on(&at.clip, &at.medium, (x, y), z.start_ms)),
                Focus::Pointer => None,
            })
            .collect();
        let narrow = at.aspect.min(1.0);
        let mut frame = Look { backdrop: -1, ..self.frame };
        // (a tall window's padding goes by its width: by its height it could leave nothing of it)
        frame.padding *= narrow;
        frame.inset *= narrow;
        if let Some(m) = s.media.iter_mut().find(|m| m.id == at.medium.id)
            && let Some(screen) = &mut m.screen
        {
            screen.frame = frame;
            screen.backdrop = self.backdrop.clone().filter(|_| at.whole);
        }
        if !at.whole {
            s.seq.background = self.backdrop.clone();
            s.compounds.all_mut().iter_mut().for_each(|k| k.sequence.background = self.backdrop.clone());
            let (cw, ch) = (s.seq.size.0 as f32, s.seq.size.1 as f32);
            let room = 2.0 * self.frame.padding * ch;
            let fits = ((cw - room) / at.size.0.max(1.0)).min((ch - room) / at.size.1.max(1.0)).clamp(0.05, 1.0);
            let inside = left(at.aspect, frame.padding + frame.inset);
            if let Some(c) = clip_mut(s, at.clip.id) {
                // (the card is larger than the picture in it, which comes out at its own size)
                let k = fits / inside;
                c.transform =
                    Transform { x: c.transform.x, y: c.transform.y, scale: c.transform.scale * k, ..c.transform };
            }
        }
        self.edge(s, &at);
        if let Some(now) = screen_of(s.media, s.seq, &s.compounds) {
            for (i, p) in looks.into_iter().enumerate() {
                let Some(p) = p else { continue };
                let (half, t) = (0.5 / s.seq.zooms[i].scale.max(1.0), s.seq.zooms[i].start_ms);
                let (x, y) = view(s).point_of(&now.clip, &now.medium, p, t);
                s.seq.zooms[i].focus = Focus::Point { x: x.clamp(half, 1.0 - half), y: y.clamp(half, 1.0 - half) };
            }
        }
        for z in &mut s.seq.zooms {
            z.feel = self.feel;
        }
        sound(s);
        let heard = s.seq.tracks.iter().any(|t| t.kind == TrackKind::Audio && !t.clips.is_empty());
        let (size, fps) = (s.seq.size, s.seq.fps);
        let settings: ExportSettings = crate::editor::take_player::film_settings(size, fps, heard);
        s.seq.export = Some(settings);
    }

    /// The cameras' edge.
    fn edge(&self, s: &mut SeqMut, screen: &Placed) {
        let rings: Vec<(Id, f32)> = cameras(screen, s.seq, &s.compounds).map(|c| (c.id, height_of(c, s.media, s.seq.size))).collect();
        for (id, high) in rings {
            if let Some(c) = clip_mut(s, id) {
                c.border = self.ring.map(|(colour, share)| (colour, (share * high).max(1.0)));
            }
        }
    }

    /// The look `p` is left with, and its camera's corners (0.5: a circle), when its screen is still there.
    fn read(p: &Project) -> Option<(Style, Option<f32>)> {
        let (seq, at) = p.canvases.iter().find_map(|c| Some((&c.sequence, screen_of(&p.media, &c.sequence, &p.compounds)?)))?;
        let screen = at.medium.screen.as_ref()?;
        let narrow = at.aspect.min(1.0);
        // (across the canvas the backdrop is the screen's own, else the canvas's)
        let (first, then) = (screen.backdrop.clone(), seq.background.clone());
        let mut look = screen.look.clone().unwrap_or_default();
        look.shrink.clear();
        let feels: Vec<Option<CanvasFeel>> = seq.zooms.iter().map(|z| z.feel).collect();
        let camera = cameras(&at, seq, &p.compounds).next();
        let share = |c: &Clip, w: f32| w / height_of(c, &p.media, seq.size).max(1.0);
        let style = Style {
            backdrop: first.or(then),
            frame: Look {
                backdrop: -1,
                padding: screen.frame.padding / narrow,
                inset: screen.frame.inset / narrow,
                ..screen.frame
            },
            screen: look,
            feel: feels.first().copied().flatten().filter(|_| feels.iter().all(|f| *f == feels[0])),
            ring: camera.map_or(Style::kept().ring, |c| c.border.map(|(colour, w)| (colour, share(c, w)))),
        };
        Some((style, camera.map(|c| c.radius)))
    }
}

fn view<'a>(s: &'a SeqMut) -> SeqRef<'a> {
    SeqRef::new(s.media, s.seq)
}

fn clip_mut<'a>(s: &'a mut SeqMut, id: Id) -> Option<&'a mut Clip> {
    let inside = s.compounds.all_mut().iter_mut().map(|k| &mut k.sequence);
    std::iter::once(&mut *s.seq).chain(inside).flat_map(|s| &mut s.tracks).flat_map(|t| &mut t.clips).find(|c| c.id == id)
}

// ---------------------------------------------------------------- the sound

/// The voice is brought to this loudness (LUFS)…
const VOICE: f32 = -16.0;
/// …turned up at most this much (dB), and never past this peak…
const MOST_UP: f32 = 12.0;
const PEAK: f32 = -1.5;
/// …and left alone when it's this quiet: nobody spoke.
const NOBODY: f32 = -48.0;

/// The microphone and the computer's sound together: the voice brought to an ordinary loudness, the
/// computer's as it was, 12 dB lower while someone speaks (the Editor's own ducking). Both are
/// the clips' own settings, to be changed in the Editor.
fn sound(s: &mut SeqMut) {
    let of = |c: &Clip| s.media.iter().find(|m| m.id == c.media);
    let mut heard: Vec<(usize, bool, PathBuf)> = Vec::new();
    for (i, t) in s.seq.tracks.iter().enumerate().filter(|(_, t)| t.kind == TrackKind::Audio) {
        let Some(m) = t.clips.first().and_then(of) else { continue };
        heard.push((i, m.name.ends_with("Microphone"), m.path.clone()));
    }
    let mic = heard.iter().any(|(_, mic, _)| *mic);
    for (i, is_mic, path) in heard {
        let track = &mut s.seq.tracks[i];
        track.name = Some(if is_mic { "Mic" } else { "System sound" }.into());
        let gain = if is_mic { voice_gain(&path) } else { 1.0 };
        for c in &mut track.clips {
            c.volume = gain;
            c.duck = mic && !is_mic;
        }
    }
}

fn voice_gain(file: &Path) -> f32 {
    let Some(l) = measured(file) else { return 1.0 };
    let Some(now) = l.integrated.filter(|l| *l > NOBODY) else { return 1.0 };
    let up = (VOICE - now).min(MOST_UP).min(PEAK - l.true_peak_db).max(-MOST_UP);
    10f32.powf(up / 20.0)
}

fn measured(file: &Path) -> Option<lightair_render::loudness::Loudness> {
    use lightair_render::export_sink::{Sound, WavSound};
    let mut wav = WavSound::open(file).ok()?;
    let format = wav.format();
    let channels = format.channels.max(1) as usize;
    let mut meter = lightair_render::loudness::Meter::new(format.rate);
    // (one channel is shared out over two in the mix, each 3 dB lower)
    let share = if channels == 1 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
    while let Some(some) = wav.read(48_000) {
        let stereo: Vec<f32> = some.chunks_exact(channels).flat_map(|f| [f[0] * share, f[channels - 1] * share]).collect();
        meter.push(&stereo);
    }
    Some(meter.loudness())
}

// ---------------------------------------------------------------- from the Editor

thread_local! {
    /// The project open in the Editor that Edit made, and its look as last seen.
    static SEEN: RefCell<Option<(Id, Style, Option<f32>)>> = const { RefCell::new(None) };
}

/// Marks `p` as the project of the recording in `folder`.
pub fn mark(p: &mut Project, folder: &Path) {
    p.extra.insert(OF.into(), folder.to_string_lossy().into_owned().into());
}

/// The Editor opened `p` (`opened`), or changed it: a changed look is the next recording's.
pub fn edited(p: &Project, opened: bool, cx: &mut App) {
    if !p.extra.contains_key(OF) {
        return;
    }
    let Some((style, corners)) = Style::read(p) else { return };
    let now = Some((p.id, style, corners));
    let was = SEEN.replace(now.clone());
    let (Some((_, style, corners)), false) = (now, opened) else { return };
    let Some((_, old, old_corners)) = was.filter(|w| w.0 == p.id) else { return };
    if style != old {
        style.keep();
        tracing::info!("quick record: the Editor's look is the next recording's");
    }
    // the camera's shape is the bubble's, so it looks before the recording as it will after
    if let Some(corners) = corners.filter(|c| Some(*c) != old_corners)
        && let Some(q) = global(cx)
    {
        q.update(cx, |q, _| {
            q.kept.bubble.round = corners >= ROUND;
            if corners < ROUND {
                q.kept.bubble.corners = corners as f64;
            }
            q.kept.save();
        });
    }
}

#[cfg(test)]
mod tests;
