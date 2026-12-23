//! The timeline's tools, as CapCut has them: the select and split tools (and picking all to
//! the left or right of a point), undo and redo, split, delete left and right of the playhead,
//! delete, markers, freeze frame, reverse, mirror, rotate and crop;
//! snapping, linkage and the preview axis (the player following the pointer over the
//! timeline); zoom, by a slider or to fit; copy, cut, paste and duplicate; and their keys.

use super::*;

/// The timeline's zoom sliders: along time, and the tracks' height.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ZoomBar {
    Time,
    Rows,
}

impl ZoomBar {
    /// The slider's ends (a log scale between them).
    fn range(self) -> (f32, f32) {
        match self {
            ZoomBar::Time => (0.05, 40.0),
            ZoomBar::Rows => (0.5, 3.0),
        }
    }
}
use super::commands::Cmd;
use lightair_render::sequence::Clip;

/// A clip's crop: left, top, right, bottom.
type Crop = (f32, f32, f32, f32);

/// What a click on the timeline does.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Select,
    /// Splits the clip where it's clicked.
    Split,
    /// Picks everything to the left (or right) of where it's clicked, on every track.
    Leftward,
    Rightward,
    /// The trim tools (editor/trim): an edge trimmed and what follows moved; a cut between two
    /// clips moved; a clip's contents moved in it; a clip moved between its neighbours.
    Ripple,
    Roll,
    Slip,
    Slide,
}

impl Tool {
    fn icon(self) -> &'static str {
        match self {
            Tool::Select => "mouse-pointer-2",
            Tool::Split => "scissors-line-dashed",
            Tool::Leftward => "chevrons-left",
            Tool::Rightward => "chevrons-right",
            Tool::Ripple => "unfold-horizontal",
            Tool::Roll => "columns-2",
            Tool::Slip => "arrow-left-right",
            Tool::Slide => "move-horizontal",
        }
    }
}

/// Clips copied: each with its medium, its track, and its start from the first one's.
#[derive(Clone)]
pub(super) struct Copied {
    clip: Clip,
    media: Option<Media>,
    track: usize,
    offset: u64,
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |w, cx| gpui_kit::component::tooltip::Tooltip::new(text).build(w, cx)
}


/// Below this width (the timeline's, px) the bar folds Freeze, Reverse, Mirror, Rotate and Crop
/// into a ⋯ menu.
const NARROW_BAR: f32 = 1240.0;

/// A frozen frame's picture in the workspace, from a frame of `name` at `at` of it.
fn frozen_file(ws: &std::path::Path, name: &str, at: u64, rgba: Vec<u8>, size: (u32, u32)) -> Result<Media, String> {
    let dir = ws.join("edits").join("frames");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name_of = |n: u32| match n {
        0 => format!("{} {at}.png", name.replace(['/', ':', '\\'], "-")),
        n => format!("{} {at} ({n}).png", name.replace(['/', ':', '\\'], "-")),
    };
    // (never over another one's: scenes share names, and an edit since makes another picture)
    let out = (0..).map(|n| dir.join(name_of(n))).find(|p| !p.exists()).ok_or("no name is free")?;
    let png = image::RgbaImage::from_raw(size.0, size.1, rgba).ok_or("the frame couldn't be read")?;
    png.save(&out).map_err(|e| e.to_string())?;
    let mut m = Media::from_file(&out).map_err(|e| e.to_string())?;
    m.name = format!("{name} (frozen)");
    Ok(m)
}

impl EditSession {
    /// The clips the tools work on: what's picked, else what's under the playhead.
    fn targets(&self) -> Vec<Id> {
        let picked = self.picked_clips();
        if !picked.is_empty() {
            return picked;
        }
        let t = self.playhead;
        self.seq().map(|s| s.tracks.iter().filter(|tr| !tr.locked).flat_map(|tr| tr.clips.iter()).filter(|c| c.start_ms <= t && t < c.end_ms()).map(|c| c.id).collect()).unwrap_or_default()
    }

    pub(super) fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        cx.notify();
    }

    /// A click on the timeline at `t` with the split or pick-a-side tool: true if it was used.
    pub(super) fn tool_click(&mut self, clip: Option<Id>, t: u64, cx: &mut Context<Self>) -> bool {
        match self.tool {
            // (the trim tools drag)
            Tool::Select | Tool::Ripple | Tool::Roll | Tool::Slip | Tool::Slide => false,
            Tool::Split => {
                let Some(c) = clip else { return true };
                let t = self.snap(t as i64, None);
                let linked = if self.linkage { self.seq().map(|s| s.linked(c)).unwrap_or_else(|| vec![c]) } else { vec![c] };
                self.change(
                    |s| {
                        split_together(s, &linked, t);
                    },
                    cx,
                );
                true
            }
            Tool::Leftward | Tool::Rightward => {
                let left = self.tool == Tool::Leftward;
                let all: Vec<Id> = self
                    .seq()
                    .map(|s| s.tracks.iter().flat_map(|tr| tr.clips.iter()).filter(|c| if left { c.start_ms < t } else { c.end_ms() > t }).map(|c| c.id).collect())
                    .unwrap_or_default();
                self.selected = all.last().copied();
                self.picked = all;
                cx.notify();
                true
            }
        }
    }

    /// Cuts away what's before (or after) the playhead of the targets.
    pub(super) fn delete_side(&mut self, left: bool, cx: &mut Context<Self>) {
        let (t, only) = (self.playhead, self.picked_clips());
        let mut first: Option<Id> = None;
        self.change(
            |s| {
                let done = if left { s.delete_left(t, &only) } else { s.delete_right(t, &only) };
                first = done.first().copied();
            },
            cx,
        );
        // the playhead to where the cut was
        if left
            && let Some(start) = first.and_then(|c| self.seq()?.clip(c)).map(|c| c.start_ms)
        {
            self.seek(start, cx);
        }
    }


    /// Mirrors (or turns a quarter) the targets' pictures.
    pub(super) fn mirror(&mut self, cx: &mut Context<Self>) {
        let targets = self.targets();
        self.change(|s| targets.iter().for_each(|c| if let Some(c) = s.clip_mut(*c) { c.flip_h = !c.flip_h }), cx);
    }

    pub(super) fn rotate(&mut self, cx: &mut Context<Self>) {
        let (targets, t) = (self.targets(), self.playhead);
        self.change(
            |s| {
                for c in &targets {
                    if let Some(c) = s.clip_mut(*c) {
                        let r = ((c.transform_at(t).rotation + 90.0) / 90.0).round() * 90.0 % 360.0;
                        kit::set_prop(c, "rotation", t, r);
                    }
                }
            },
            cx,
        );
    }

    /// The picked video clip's frame at the playhead, held for 3 s (made on a thread).
    pub(super) fn freeze(&mut self, cx: &mut Context<Self>) {
        let t = self.playhead;
        let Some(seq) = self.view() else { return };
        let here = |c: &Clip| c.start_ms <= t && t < c.end_ms();
        // (a recording's scene: the canvas's picture of it)
        let scene = self.targets().into_iter().find_map(|id| seq.clip(id).filter(|c| c.is_scene() && here(c))).cloned();
        if let Some(scene) = scene {
            return self.freeze_scene(scene, cx);
        }
        let target = self.targets().into_iter().find_map(|id| {
            let c = seq.clip(id)?;
            let m = seq.media(c.media)?;
            (c.content.is_none() && m.kind == MediaKind::Video && here(c)).then(|| (c.clone(), m.clone()))
        });
        let (Some((clip, media)), Some(ws)) = (target, self.workspace.clone()) else {
            self.note = Some("Put the playhead over a video clip to freeze its frame.".into());
            cx.notify();
            return;
        };
        let at = clip.source_held(t);
        // (a frame a privacy cut's cover hides would be a picture of its own, with no cover)
        let hidden = self.view().is_some_and(|s| lightair_render::covers::hidden(s, &clip).iter().any(|(a, b)| (*a..*b).contains(&at)));
        if hidden {
            self.note = Some("A privacy cut hides this frame: remove it first.".into());
            cx.notify();
            return;
        }
        // (with its faces hidden, when they are on the clip)
        let blur = lightair_render::face_blur::on(&clip.effects).cloned();
        let tx = self.tx.clone();
        self.note = Some("Freezing the frame…".into());
        // (a take's screen: as it's shown there, zoomed in with its pointer)
        let shown = media.screen.is_some().then(|| self.owned()).flatten();
        std::thread::spawn(move || {
            let r = (|| {
                let shown = match shown {
                    Some(o) => {
                        let mut r = SequenceRenderer::new(o.view()).map_err(|e| e.to_string())?;
                        Some(r.screen_still(clip.id, t).ok_or("the frame couldn't be read")?)
                    }
                    None => None,
                };
                let size = (media.width.max(2) & !1, media.height.max(2) & !1);
                let (size, mut rgba) = match &shown {
                    Some((rgba, size, _)) => (*size, rgba.clone()),
                    None => (size, lightair_render::media::frame_at(&media.path, at, size).map_err(|e| e.to_string())?),
                };
                if let Some(b) = blur.as_ref().filter(|_| shown.is_none()) {
                    rgba = lightair_render::face_blur::still(b, &media, at, 60, &rgba, size).ok_or("its faces couldn't be found to blur them")?;
                }
                let m = frozen_file(&ws, &media.name, at, rgba, size)?;
                Ok::<_, String>((m, shown.map(|(_, _, hidden)| hidden)))
            })();
            let hidden = r.as_ref().ok().map(|(_, h): &(Media, Option<Vec<_>>)| h.clone()).unwrap_or_default();
            let _ = tx.send(Done::Frozen(clip.id, t, r.map(|(m, _)| m), hidden));
        });
        cx.notify();
    }

    /// [`EditSession::freeze`] for a recording's scene: what the canvas shows of it at the playhead, its
    /// faces hidden where they are.
    fn freeze_scene(&mut self, clip: Clip, cx: &mut Context<Self>) {
        let t = self.playhead;
        let at = clip.source_held(t);
        let project = self.project.as_ref();
        let scene = clip.compound.and_then(|id| project?.compound(id)).cloned();
        let (Some(scene), Some(mut o), Some(ws)) = (scene, self.owned(), self.workspace.clone()) else { return };
        let on = |cuts: Vec<(u64, u64)>, t: u64| cuts.iter().any(|(a, b)| (*a..*b).contains(&t));
        use lightair_render::covers;
        // (under a cover on the canvas or in the scene, or where one would have to be)
        if on(covers::hidden(o.view(), &clip), at) || on(covers::covers(&o.seq), t) || on(covers::covers(&scene.sequence), at) {
            self.note = Some("A privacy cut hides this frame: remove it first.".into());
            cx.notify();
            return;
        }
        // (what's behind the scene stays the canvas's)
        let name = scene.name;
        o.seq = scene.sequence;
        o.seq.background = None;
        let tx = self.tx.clone();
        self.note = Some("Freezing the frame…".into());
        std::thread::spawn(move || {
            let r = (|| {
                if !lightair_render::face_blur::prepare_at(o.view(), at) {
                    return Err("its faces couldn't be found to blur them".to_string());
                }
                let mut r = SequenceRenderer::new(o.view()).map_err(|e| e.to_string())?;
                let (rgba, size) = r.whole_still(at).ok_or("the frame couldn't be read")?;
                frozen_file(&ws, &name, at, rgba, size)
            })();
            let _ = tx.send(Done::Frozen(clip.id, t, r, None));
        });
        cx.notify();
    }

    pub(super) fn take_frozen(&mut self, clip: Id, t: u64, r: Result<Media, String>, hidden: Option<Vec<(f32, f32, f32, f32)>>, cx: &mut Context<Self>) {
        let m = match r {
            Ok(m) => m,
            Err(e) => {
                self.note = Some(format!("The frame couldn't be frozen: {e}").into());
                cx.notify();
                return;
            }
        };
        self.note = None;
        let mut made = None;
        // (inside a scene the show's clock goes on, its sound with it: the frame is over the clip's next
        // 3 s, and nothing after it moves)
        let inside = self.outer_scene().is_some();
        // (its sound opens with it; a raw take's objects are linked too, and only this one stands still)
        let linked = |s: &Sequence| -> Vec<Id> {
            let alone = !self.linkage || inside || s.clip(clip).is_none_or(|c| c.object.is_some());
            let sound = |c: &Id| s.find(*c).is_some_and(|(t, _)| s.tracks[t].kind == TrackKind::Audio && !s.tracks[t].locked);
            let with = if alone { Vec::new() } else { s.linked(clip) };
            with.into_iter().filter(|c| *c != clip && sound(c)).collect()
        };
        let sounds = self.seq().map(linked).unwrap_or_default();
        self.change(
            |s| {
                let Some((track, _)) = s.find(clip) else { return };
                let of = s.clip(clip).cloned();
                let mut long = 3_000;
                if inside {
                    let end = s.clip(clip).map_or(t, |c| c.end_ms());
                    long = long.min(end.saturating_sub(t)).max(1);
                    if t + long < end {
                        s.split(clip, t + long);
                    }
                }
                let mut tracks = vec![track];
                tracks.extend(sounds.iter().filter_map(|c| s.find(*c)).map(|f| f.0));
                tracks.sort_unstable();
                tracks.dedup();
                let halves: Vec<Id> = [clip].into_iter().chain(sounds).collect();
                split_together(s, &halves, t);
                if inside {
                    s.tracks[track].clips.retain(|c| !(t..t + long).contains(&c.start_ms));
                } else {
                    // what's after moves on by the frame's 3 s
                    for on in tracks {
                        for c in s.tracks[on].clips.iter_mut().filter(|c| c.start_ms >= t) {
                            c.start_ms += long;
                        }
                    }
                }
                let id = s.add_media(m);
                let mut still = Clip::new(id, t, long);
                still.out_ms = long;
                // a scene: as its clip is shown
                if let Some(c) = of.as_ref().filter(|c| c.is_scene()) {
                    still.transform = c.transform_at(t);
                    (still.crop, still.radius, still.border) = (c.crop_at(t), c.radius, c.border);
                    (still.flip_h, still.flip_v, still.tilt) = (c.flip_h, c.flip_v, c.tilt);
                    (still.blend, still.filter, still.effects) = (c.blend, c.filter, c.effects_at(t));
                    (still.key, still.masks, still.grade) = (c.key, c.masks.clone(), c.grade.clone());
                }
                // an object of a raw take: where it was, with what's hidden on it
                if let Some(c) = of.filter(|c| c.object.is_some()) {
                    still.transform = c.transform_at(t);
                    (still.crop, still.radius, still.border) = (c.crop_at(t), c.radius, c.border);
                    (still.flip_h, still.flip_v) = (c.flip_h, c.flip_v);
                    still.hidden = hidden.unwrap_or(c.hidden);
                    (still.object, still.shrinks) = (c.object, c.shrinks);
                }
                made = Some(still.id);
                s.tracks[track].clips.push(still);
                s.tracks[track].sort();
            },
            cx,
        );
        self.pick_only(made);
        cx.notify();
    }

    /// The picked clip played backwards (its piece made into a file on a thread).
    pub(super) fn reverse(&mut self, cx: &mut Context<Self>) {
        let Some(seq) = self.view() else { return };
        let target = self.picked_clips().into_iter().find_map(|id| {
            let c = seq.clip(id)?;
            let m = seq.media(c.media)?;
            (c.content.is_none() && m.studio_take.is_none() && m.kind != MediaKind::Image).then(|| (c.clone(), m.clone()))
        });
        let (Some((clip, media)), Some(ws)) = (target, self.workspace.clone()) else {
            self.note = Some("Pick a video or sound clip to reverse.".into());
            cx.notify();
            return;
        };
        // (the file made is a picture of its own, that no cover would follow)
        let hidden = self.view().is_some_and(|s| lightair_render::covers::hidden(s, &clip).iter().any(|(a, b)| *a < clip.out_ms && *b > clip.in_ms));
        if hidden {
            self.note = Some("A privacy cut hides some of this clip. Remove the cut here first, or split the clip around it, to reverse it.".into());
            cx.notify();
            return;
        }
        let tx = self.tx.clone();
        self.note = Some("Reversing…".into());
        std::thread::spawn(move || {
            let r = (|| {
                let dir = ws.join("edits").join("reversed");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let ext = if media.kind == MediaKind::Audio { "wav" } else { "mp4" };
                let out = dir.join(format!("{} {}-{} reversed.{ext}", media.name.replace(['/', ':', '\\'], "-"), clip.in_ms, clip.out_ms));
                // its pictures read from the end and its sound read backwards by Lightair's
                // reader and encoders; a sound file: a WAV
                let sound = media.kind == MediaKind::Audio || !media.audio.is_empty();
                lightair_render::proxy::reverse(&media.path, clip.stream, sound, (clip.in_ms, clip.out_ms), &out).map_err(|e| e.to_string())?;
                let mut m = Media::from_file(&out).map_err(|e| e.to_string())?;
                m.name = format!("{} (reversed)", media.name);
                Ok(m)
            })();
            let _ = tx.send(Done::Reversed(clip.id, r));
        });
        cx.notify();
    }

    pub(super) fn take_reversed(&mut self, clip: Id, r: Result<Media, String>, cx: &mut Context<Self>) {
        match r {
            Ok(m) => {
                self.note = None;
                self.change(
                    |s| {
                        let len = m.duration_ms;
                        let id = s.add_media(m);
                        if let Some(c) = s.clip_mut(clip) {
                            let keep = c.len_ms();
                            c.media = id;
                            c.in_ms = 0;
                            c.out_ms = len.min(((keep as f64) * c.speed.max(0.05) as f64).round() as u64).max(1);
                        }
                    },
                    cx,
                );
            }
            Err(e) => self.note = Some(format!("It couldn't be reversed: {e}").into()),
        }
        cx.notify();
    }

    // ------------------------------------------------------------ copy, paste, duplicate

    /// What's picked, with the clips linked to it (linkage on).
    pub(super) fn picked_with_links(&self) -> Vec<Id> {
        let Some(seq) = self.seq() else { return Vec::new() };
        let mut all = self.picked_clips();
        if self.linkage {
            for c in all.clone() {
                for l in seq.linked(c) {
                    if !all.contains(&l) {
                        all.push(l);
                    }
                }
            }
        }
        all
    }

    pub fn copy_picked(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_with_links();
        let Some(seq) = self.view() else { return };
        let mut copied: Vec<Copied> = picked
            .iter()
            .filter_map(|id| {
                let (t, _) = seq.find(*id)?;
                let c = seq.clip(*id)?.clone();
                Some(Copied { media: seq.media(c.media).cloned(), clip: c, track: t, offset: 0 })
            })
            .collect();
        let first = copied.iter().map(|c| c.clip.start_ms).min().unwrap_or(0);
        for c in &mut copied {
            c.offset = c.clip.start_ms - first;
        }
        self.note = Some(format!("{} copied", if copied.len() == 1 { "1 clip".to_string() } else { format!("{} clips", copied.len()) }).into());
        self.clipboard = copied;
        cx.notify();
    }

    pub fn cut_picked(&mut self, cx: &mut Context<Self>) {
        self.copy_picked(cx);
        // what was copied goes: linked clips too
        let gone = self.picked_with_links();
        self.picked = gone;
        self.delete_selected(cx);
    }

    /// The copied clips from `at` (the playhead): on their tracks where free, else on tracks
    /// of their own.
    pub fn paste_at(&mut self, at: Option<u64>, cx: &mut Context<Self>) {
        if self.clipboard.is_empty() {
            return;
        }
        let (copied, at) = (self.clipboard.clone(), at.unwrap_or(self.playhead));
        let mut made = Vec::new();
        self.change(
            |s| {
                // new links for the copies, so they don't go with the originals
                let mut links: std::collections::HashMap<Id, Id> = Default::default();
                // (their tracks as they are before any is added, and those added in the same order)
                let tracks: Vec<Id> = s.tracks.iter().map(|t| t.id).collect();
                let mut above = 0;
                let mut copied = copied;
                copied.sort_by_key(|c| c.track);
                let mut added: std::collections::HashMap<usize, Id> = Default::default();
                for c in copied {
                    let mut clip = c.clip.clone();
                    clip.id = Id::new();
                    clip.start_ms = at + c.offset;
                    clip.link = clip.link.map(|l| *links.entry(l).or_default());
                    if let Some(m) = &c.media
                        && s.media(m.id).is_none()
                    {
                        s.add_media(m.clone());
                    }
                    let len = clip.len_ms();
                    let on = |id: Option<&Id>| s.tracks.iter().position(|t| Some(&t.id) == id);
                    let own = on(tracks.get(c.track));
                    let kind = own.map_or(TrackKind::Video, |t| s.tracks[t].kind);
                    let free = |t: &usize| !s.tracks[*t].locked && s.tracks[*t].free(clip.start_ms, clip.start_ms + len, None);
                    let track = if let Some(t) = own.filter(free).or_else(|| on(added.get(&c.track)).filter(free)) {
                        t
                    } else {
                        let t = lightair_render::sequence::Track::empty(kind);
                        added.insert(c.track, t.id);
                        match kind {
                            TrackKind::Video => {
                                s.tracks.insert(above, t);
                                above += 1;
                                above - 1
                            }
                            TrackKind::Audio => {
                                s.tracks.push(t);
                                s.tracks.len() - 1
                            }
                        }
                    };
                    made.push(clip.id);
                    s.tracks[track].clips.push(clip);
                    s.tracks[track].sort();
                }
            },
            cx,
        );
        self.selected = made.last().copied();
        self.picked = made;
        cx.notify();
    }

    /// Copies of the picked clips right after them.
    pub fn duplicate_picked(&mut self, cx: &mut Context<Self>) {
        let end = self.picked_with_links().iter().filter_map(|c| self.seq()?.clip(*c)).map(|c| c.end_ms()).max();
        let Some(end) = end else { return };
        self.copy_picked(cx);
        self.paste_at(Some(end), cx);
    }

    // ------------------------------------------------------------ the playhead

    /// Moves the playhead by frames, from frame start to frame start on the canvas's grid
    /// (exact at 29.97: a step always moves, and a thousand of them land on frame 1000).
    pub(super) fn step(&mut self, frames: i64, cx: &mut Context<Self>) {
        let rate = self.rate();
        let t = rate.step(self.playhead, frames);
        let end = self.seq().map_or(0, |s| s.duration_ms());
        self.seek(t.min(rate.snap(end)), cx);
    }

    pub(super) fn jump_cut(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let mut cuts = seq.snap_points(None);
        cuts.extend(seq.markers.iter().map(|m| m.at_ms));
        cuts.sort();
        cuts.dedup();
        let t = self.playhead;
        let to = if forward { cuts.into_iter().find(|c| *c > t + 1) } else { cuts.into_iter().rev().find(|c| *c + 1 < t) };
        if let Some(to) = to {
            self.seek(to, cx);
        }
    }

    // ------------------------------------------------------------ zoom

    /// Zoom from a slider's place (0..1, on a log scale): along time, or the tracks' height
    /// (the track at the top of the view staying there).
    fn zoom_from(&mut self, bar: ZoomBar, f: f32, cx: &mut Context<Self>) {
        let (lo, hi) = bar.range();
        let v = (lo.ln() + f.clamp(0.0, 1.0) * (hi.ln() - lo.ln())).exp();
        match bar {
            ZoomBar::Time => self.zoom = v,
            ZoomBar::Rows => {
                let k = v / self.rows_zoom;
                self.scroll_y = self.scroll_y() * k;
                self.rows_zoom = v;
            }
        }
        cx.emit(super::Tick::Timeline);
    }

    fn zoom_place(&self, bar: ZoomBar) -> f32 {
        let (lo, hi) = bar.range();
        let v = match bar {
            ZoomBar::Time => self.zoom,
            ZoomBar::Rows => self.rows_zoom,
        };
        (v.ln() - lo.ln()) / (hi.ln() - lo.ln())
    }

    /// A zoom slider: a line with a knob, dragged or clicked along.
    fn zoom_slider(&self, bar: ZoomBar, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let bounds = match bar {
            ZoomBar::Time => self.zoom_bar.clone(),
            ZoomBar::Rows => self.rows_bar.clone(),
        };
        let place = self.zoom_place(bar).clamp(0.0, 1.0);
        div()
            .id(match bar {
                ZoomBar::Time => "ed-zoom-bar",
                ZoomBar::Rows => "ed-rows-bar",
            })
            .relative()
            .w(px(width))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .child(canvas(move |b, _, _| *bounds.borrow_mut() = Some(b), |_, _, _, _| {}).absolute().size_full())
            .child(div().w_full().h(px(2.)).rounded_full().bg(tok::border_strong()))
            .child(div().absolute().left(px(place * (width - 6.0))).size(px(10.)).rounded_full().bg(tok::text()))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.zoom_dragging = Some(bar);
                this.zoom_at(bar, ev.position.x, cx);
            }))
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                if this.zoom_dragging == Some(bar) {
                    this.zoom_at(bar, ev.position.x, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.zoom_dragging = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.zoom_dragging = None))
    }

    /// The whole sequence in view.
    pub(super) fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        let width = self.timeline_bounds.borrow().map_or(1200.0, |b| f32::from(b.size.width) - HEADER_W - 40.0);
        let len = self.seq().map_or(0, |s| s.duration_ms()).max(1_000) as f32 / 1000.0;
        self.zoom = (width / len / PPS).clamp(0.05, 40.0);
        self.scroll_ms = 0.0;
        cx.emit(super::Tick::Timeline);
    }

    // ------------------------------------------------------------ the preview axis

    /// The pointer over the timeline: the player shows that moment (preview axis on).
    pub(super) fn hover_at(&mut self, x: Option<Pixels>, cx: &mut Context<Self>) {
        if !self.axis || self.playing.is_some() || self.drag.is_some() || self.marquee.is_some() {
            return;
        }
        let t = x.and_then(|x| self.time_at(x)).map(|t| t.min(self.seq().map_or(0, |s| s.duration_ms())));
        if t == self.hover {
            return;
        }
        self.hover = t;
        self.request(t.unwrap_or(self.playhead));
        cx.emit(super::Tick::Timeline);
    }

    // ------------------------------------------------------------ keys

    /// The Editor's keys (when no text field has them): true if it took the key.
    pub fn key(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        self.key_down(k, false, cx)
    }

    /// A key pressed (`held`: repeating while held down): true if the Editor took it. J, K
    /// and L shuttle (they need to know a key is held).
    pub fn key_down(&mut self, k: &Keystroke, held: bool, cx: &mut Context<Self>) -> bool {
        // ⌫ with keys picked on a clip: those keys go (editor/clip_keys)
        let plain = !(k.modifiers.shift || k.modifiers.platform || k.modifiers.control || k.modifiers.alt);
        if plain && (k.key == "backspace" || k.key == "delete") && self.delete_picked_keys(cx) {
            return true;
        }
        // ⌫ with a transition picked: it goes (editor/trans_ui)
        if plain && (k.key == "backspace" || k.key == "delete") && self.delete_picked_transition(cx) {
            return true;
        }
        match super::commands::command_for(k) {
            Some(cmd) if Self::is_shuttle(cmd) => {
                self.shuttle_key(cmd, held, cx);
                true
            }
            Some(cmd) => {
                self.run(cmd, cx);
                true
            }
            None => false,
        }
    }

    /// A key let go (K's steps and slow motion end with it).
    pub fn key_up(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        // (by the key alone: a modifier let go first doesn't keep K held)
        let cmd = [Cmd::ShuttleBack, Cmd::ShuttleStop, Cmd::ShuttleForward].into_iter().find(|c| {
            let keys = c.keys();
            !keys.is_empty() && keys.rsplit('-').next().is_some_and(|key| key.eq_ignore_ascii_case(&k.key))
        });
        if let Some(cmd) = cmd {
            self.shuttle_key_up(cmd, cx);
        }
    }

    // ------------------------------------------------------------ the bar

    pub(super) fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let tool = self.tool;
        let picker = Button::new("ed-tool").icon(ui::icon(tool.icon())).xsmall().ghost().dropdown_caret(true).dropdown_menu(move |menu, _, _| {
            let item = |label: &'static str, cmd: Cmd, t: Tool| {
                let me = me.clone();
                let keys = super::commands::display(&cmd.keys());
                PopupMenuItem::new(format!("{label}    {keys}")).icon(ui::icon(t.icon())).checked(tool == t).on_click(move |_, _, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| this.set_tool(t, cx));
                    }
                })
            };
            menu.item(item("Select", Cmd::SelectTool, Tool::Select))
                .item(item("Split", Cmd::SplitTool, Tool::Split))
                .item(item("Select leftward", Cmd::LeftwardTool, Tool::Leftward))
                .item(item("Select rightward", Cmd::RightwardTool, Tool::Rightward))
                .separator()
                .item(item("Ripple", Cmd::RippleTool, Tool::Ripple))
                .item(item("Roll (⌥: one side, a J or L cut)", Cmd::RollTool, Tool::Roll))
                .item(item("Slip", Cmd::SlipTool, Tool::Slip))
                .item(item("Slide", Cmd::SlideTool, Tool::Slide))
        });
        let sep = || div().w(px(1.)).h(px(16.)).mx_1().bg(tok::border());
        let button = |id: &'static str, icon: &'static str, label: &'static str| ui::icon_button(id, icon, tok::text_secondary()).tooltip(tip(label));
        // a command's button: its name and keys (as chosen in Settings) in its tooltip
        let command = |id: &'static str, icon: &'static str, cmd: Cmd| ui::icon_button(id, icon, tok::text_secondary()).tooltip(ui::tip(Self::tip_for(cmd)));
        let toggle = |id: &'static str, icon: &'static str, label: &'static str, on: bool| {
            ui::icon_button(id, icon, if on { tok::accent_primary() } else { tok::text_tertiary() }).tooltip(tip(label)).when(on, |d| d.bg(tok::bg_selected()))
        };
        let slider = self.zoom_slider(ZoomBar::Time, 110.0, cx);
        // narrower than the whole bar: the clip edits used least fold into ⋯
        let narrow = self.timeline_bounds.borrow().is_some_and(|b| f32::from(b.size.width) < NARROW_BAR);
        // the tracks' height: a slider only
        let rows = div()
            .id("ed-rows")
            .flex()
            .items_center()
            .gap_1()
            .tooltip(tip("Track height"))
            .child(ui::icon("unfold-vertical").size(px(14.)).text_color(tok::text_tertiary()))
            .child(self.zoom_slider(ZoomBar::Rows, 64.0, cx));
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .px_2()
            .h(px(40.))
            .border_t_1()
            .border_b_1()
            .border_color(tok::border())
            .child(button("ed-t-add", "plus", "Import media").on_click(cx.listener(|this, _, w, cx| this.import(w, cx))))
            .child(picker)
            .child(sep())
            .child(button("ed-t-undo", "undo-2", "Undo").on_click(cx.listener(|this, _, _, cx| this.undo(true, cx))))
            .child(button("ed-t-redo", "redo-2", "Redo").on_click(cx.listener(|this, _, _, cx| this.undo(false, cx))))
            .child(sep())
            .child(command("ed-split", "lightair-split", Cmd::Split).on_click(cx.listener(|this, _, _, cx| this.split(cx))))
            .child(command("ed-t-dl", "lightair-trim-start", Cmd::DeleteLeft).on_click(cx.listener(|this, _, _, cx| this.delete_side(true, cx))))
            .child(command("ed-t-dr", "lightair-trim-end", Cmd::DeleteRight).on_click(cx.listener(|this, _, _, cx| this.delete_side(false, cx))))
            .child(button("ed-del", "trash", "Delete (⌫)").on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))))
            .child(sep())
            // insert, overwrite, lift, extract, ripple delete (editor/source)
            .child(self.edit_buttons(cx))
            .child(sep())
            .child(command("ed-t-mark", "flag", Cmd::Marker).on_click(cx.listener(|this, _, _, cx| this.add_marker_here(false, cx))))
            // the clip edits used least: in a ⋯ menu when the timeline is narrow
            .when(!narrow, |d| {
                d.child(button("ed-t-freeze", "snowflake", "Freeze frame: 3 s of the frame at the playhead").on_click(cx.listener(|this, _, _, cx| this.freeze(cx))))
                    .child(button("ed-t-rev", "rewind", "Reverse").on_click(cx.listener(|this, _, _, cx| this.reverse(cx))))
                    .child(button("ed-t-mirror", "flip-horizontal-2", "Mirror").on_click(cx.listener(|this, _, _, cx| this.mirror(cx))))
                    .child(button("ed-t-rotate", "rotate-cw", "Rotate 90°").on_click(cx.listener(|this, _, _, cx| this.rotate(cx))))
                    .child(button("ed-t-crop", "crop", "Crop (in the inspector)").on_click(cx.listener(|this, _, _, cx| this.crop_in_inspector(cx))))
            })
            .when(narrow, |d| d.child(self.more_edits_menu(cx)))
            .child(sep())
            .child(
                ui::icon_button("ed-vo", if self.recorder.is_some() { "square" } else { "mic" }, if self.recorder.is_some() { rgb(0xEF4444).into() } else { tok::text_secondary() })
                    .tooltip(tip(if self.recorder.is_some() { "Stop and place the voice-over" } else { "Voice-over: record it, or make it from text" }))
                    .on_click(cx.listener(|this, _, window, cx| this.open_voice_sheet(window, cx))),
            )
            .when_some(self.recorder.as_ref(), |d, r| {
                let s = r.began.elapsed().as_secs();
                d.child(div().text_size(px(12.)).text_color(rgb(0xEF4444)).child(format!("● {}:{:02}", s / 60, s % 60)))
            })
            .child(sep())
            .child(self.match_frame_button(cx))
            .child(div().flex_1())
            .when_some(self.note.clone(), |d, n| d.child(div().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).overflow_hidden().text_ellipsis().whitespace_nowrap().child(n)))
            .when_some(self.proxying.clone(), |d, (name, f)| {
                d.child(div().pl_3().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(12.)).text_color(tok::text_tertiary()).child(format!("Proxy for “{name}” {:.0}%", f * 100.0)))
            })
            .child(div().flex_1())
            .child(toggle("ed-t-snap", "between-horizontal-start", crate::ui::keys_static("Snapping"), self.snapping).on_click(cx.listener(|this, _, _, cx| {
                this.snapping = !this.snapping;
                cx.notify();
            })))
            .child(self.snap_menu_button(cx))
            .child(toggle("ed-t-magnet", "magnet", "Magnet: keeps the main track's clips end to end; what's cut or moved out closes up.", self.magnet).on_click(cx.listener(|this, _, _, cx| {
                let on = !this.magnet;
                this.set_magnet(on);
                cx.notify();
            })))
            .child(toggle("ed-t-link", if self.linkage { "link" } else { "unlink" }, "Linkage: linked clips go together (⌥-drag moves one alone)", self.linkage).on_click(cx.listener(|this, _, _, cx| {
                let on = !this.linkage;
                this.set_linkage(on, cx)
            })))
            .child(toggle("ed-t-axis", "scan-line", "Preview axis: the player follows the pointer", self.axis).on_click(cx.listener(|this, _, _, cx| {
                this.axis = !this.axis;
                cx.notify();
            })))
            .child(toggle("ed-scrub", "audio-waveform", "Hear the sound while scrubbing", self.scrub_audio).on_click(cx.listener(|this, _, _, cx| {
                this.scrub_audio = !this.scrub_audio;
                cx.notify();
            })))
            .child(sep())
            .child(rows)
            .child(sep())
            .child(command("ed-zout", "zoom-out", Cmd::ZoomOut).on_click(cx.listener(|this, _, _, cx| {
                this.zoom = (this.zoom / 1.5).max(0.05);
                cx.notify();
            })))
            .child(slider)
            .child(command("ed-zin", "zoom-in", Cmd::ZoomIn).on_click(cx.listener(|this, _, _, cx| {
                this.zoom = (this.zoom * 1.5).min(40.0);
                cx.notify();
            })))
            .child(command("ed-zfit", "maximize-2", Cmd::ZoomFit).on_click(cx.listener(|this, _, _, cx| this.zoom_to_fit(cx))))
    }

    /// Freeze, Reverse, Mirror, Rotate and Crop in one ⋯ menu (a narrow timeline's bar).
    fn more_edits_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        Button::new("ed-t-more").icon(ui::icon("ellipsis")).xsmall().ghost().tooltip("More clip edits").dropdown_menu(move |menu, _, _| {
            let item = |label: &'static str, icon: &'static str, f: fn(&mut EditSession, &mut Context<EditSession>)| {
                let me = me.clone();
                PopupMenuItem::new(label).icon(ui::icon(icon)).on_click(move |_, _, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, f);
                    }
                })
            };
            menu.item(item("Freeze frame", "snowflake", |this, cx| this.freeze(cx)))
                .item(item("Reverse", "rewind", |this, cx| this.reverse(cx)))
                .item(item("Mirror", "flip-horizontal-2", |this, cx| this.mirror(cx)))
                .item(item("Rotate 90°", "rotate-cw", |this, cx| this.rotate(cx)))
                .item(item("Crop", "crop", |this, cx| this.crop_in_inspector(cx)))
        })
    }

    /// Crop is in the inspector: its tab shown, with a word where.
    fn crop_in_inspector(&mut self, cx: &mut Context<Self>) {
        self.tab = InspectorTab::Video;
        self.note = Some("Crop: in the inspector, under the transform.".into());
        cx.notify();
    }

    /// The chevron beside Snapping: Snap to, four checkboxes (what a drag snaps to), kept with
    /// the project.
    fn snap_menu_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use lightair_render::sequence::SnapSet;
        let set = self.seq().map_or(SnapSet::default(), |s| s.snap_to);
        let me = cx.entity().downgrade();
        Button::new("ed-t-snap-to").icon(ui::icon("chevron-down")).xsmall().ghost().tooltip("Snap to").dropdown_menu(move |menu, _, _| {
            let row = |label: &'static str, hint: &'static str, on: bool, pick: fn(&mut SnapSet) -> &mut bool| {
                let me = me.clone();
                PopupMenuItem::element(move |_, _| {
                    div().flex().items_center().justify_between().gap_4().min_w(px(190.)).child(label).child(ui::info(SharedString::from(format!("snap-{label}")), hint))
                })
                .checked(on)
                .on_click(move |_, _, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| {
                            if let Some(s) = this.sequence_mut() {
                                let f = pick(&mut s.snap_to);
                                *f = !*f;
                            }
                            this.model.commit();
                            cx.notify();
                        });
                    }
                })
            };
            menu.item(PopupMenuItem::label("Snap to"))
                .item(row("Clip edges", "The start and end of every clip on every track.", set.clip_edges, |s| &mut s.clip_edges))
                .item(row("Markers", "Marker times, and a marker's end when it has a length.", set.markers, |s| &mut s.markers))
                .item(row("In and out", "The in and out points of the work area.", set.in_out, |s| &mut s.in_out))
                .item(row("Playhead", "The playhead's position.", set.playhead, |s| &mut s.playhead))
        })
    }

    fn zoom_at(&mut self, bar: ZoomBar, x: Pixels, cx: &mut Context<Self>) {
        let bounds = match bar {
            ZoomBar::Time => *self.zoom_bar.borrow(),
            ZoomBar::Rows => *self.rows_bar.borrow(),
        };
        let Some(b) = bounds else { return };
        let f = (f32::from(x - b.origin.x) - 5.0) / (f32::from(b.size.width) - 6.0).max(1.0);
        self.zoom_from(bar, f, cx);
    }

    /// The inspector's crop.
    pub(super) fn crop_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let set = move |this: &mut Self, f: &dyn Fn(&mut Crop), cx: &mut Context<Self>| this.change(|s| if let Some(c) = s.clip_mut(cid) { f(&mut c.crop) }, cx);
        use std::rc::Rc;
        let _ = set;
        let pct: Rc<dyn Fn(f32) -> String> = Rc::new(|v| format!("{:.0}%", v * 100.0));
        body.child(self.keyed_title(c, "CROP", &lightair_render::keys::CROP, cx))
            .child(self.keyed(c, "crop.l", "Left", pct.clone(), 0.05, (0.0, 0.9), cx))
            .child(self.keyed(c, "crop.r", "Right", pct.clone(), 0.05, (0.0, 0.9), cx))
            .child(self.keyed(c, "crop.t", "Top", pct.clone(), 0.05, (0.0, 0.9), cx))
            .child(self.keyed(c, "crop.b", "Bottom", pct, 0.05, (0.0, 0.9), cx))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(self.chips("ed-flip", &[("Mirror", 0u8), ("Flip", 1)], if c.flip_h { 0 } else if c.flip_v { 1 } else { 9 }, move |this, v, cx| {
                        this.change(|s| if let Some(c) = s.clip_mut(cid) { if v == 0 { c.flip_h = !c.flip_h } else { c.flip_v = !c.flip_v } }, cx)
                    }, cx))
                    .child(Button::new("ed-crop-reset").label("Reset").xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                        this.change(|s| if let Some(c) = s.clip_mut(cid) {
                            c.crop = (0.0, 0.0, 0.0, 0.0);
                            c.flip_h = false;
                            c.flip_v = false;
                        }, cx)
                    }))),
            )
    }
}

/// Splits `clips` at `t`; the right halves linked together anew (apart from the left ones).
/// Splits `clips` at `t`, their right halves linked together anew; each clip split with its
/// right half.
pub(super) fn split_together(s: &mut Sequence, clips: &[Id], t: u64) -> Vec<(Id, Id)> {
    let link = (clips.len() > 1).then(Id::new);
    let mut halves = Vec::new();
    for c in clips {
        if let Some(right) = s.split(*c, t) {
            halves.push((*c, right));
            if let Some(r) = s.clip_mut(right) {
                r.link = link.or(r.link.map(|_| Id::new()));
            }
        }
    }
    halves
}

impl EditSession {
    /// For the screenshot hook: every clip picked, two markers, the split tool.
    pub fn hook_tools(&mut self, cx: &mut Context<Self>) {
        self.change(
            |s| {
                s.toggle_marker(4_000, 10);
                s.toggle_marker(15_000, 10);
            },
            cx,
        );
        self.select_all(cx);
        self.tool = Tool::Split;
        self.seek(6_000, cx);
    }
}

impl EditSession {
    /// For the check hook: the first clip's right edge dragged 100 points left, as a drag
    /// would (once the timeline is laid out); its length before and after, logged.
    pub fn hook_trim(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                let Some(b) = *this.timeline_bounds.borrow() else { return };
                let Some(c) = this.seq().and_then(|s| s.tracks.iter().find(|t| t.kind == TrackKind::Video)).and_then(|t| t.clips.first()).cloned() else { return };
                let before = c.len_ms();
                let x = f32::from(b.origin.x) + HEADER_W + this.x_of(c.end_ms()) - 100.0;
                let y = this.track_top(this.seq().and_then(|s| s.find(c.id)).map_or(0, |f| f.0)).unwrap_or(0.0) + 20.0;
                this.begin_drag(Drag::TrimEnd(c.id));
                this.drag_to(point(px(x), px(y)), cx);
                this.drag_end(cx);
                let after = this.seq().and_then(|s| s.clip(c.id)).map_or(0, |c| c.len_ms());
                tracing::info!(before, after, "CHECK trim end by 100 points");
            });
        })
        .detach();
    }
}

impl EditSession {
    /// For the check hook: the first two video clips linked, then the second dragged 100 points
    /// right three ways (as it is; with ⌥; linkage off), and where both went, logged.
    pub fn hook_alone(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            let _ = this.update(cx, |this, cx| {
                let Some(b) = *this.timeline_bounds.borrow() else { return };
                let ids: Vec<Id> = this.seq().and_then(|s| s.tracks.iter().find(|t| t.kind == TrackKind::Video)).map(|t| t.clips.iter().map(|c| c.id).collect()).unwrap_or_default();
                let [a, second, ..] = ids[..] else { return };
                let link = Id::new();
                this.change(|s| [a, second].iter().for_each(|c| if let Some(c) = s.clip_mut(*c) { c.link = Some(link) }), cx);
                for (way, alone, linkage) in [("linked", false, true), ("option", true, true), ("linkage off", false, false)] {
                    this.pick_only(None);
                    this.set_linkage(true, cx);
                    // picked as a click would (with linkage, the pair), then linkage switched
                    this.pick_for_drag(second, false);
                    this.set_linkage(linkage, cx);
                    let start = |this: &Self, c: Id| this.seq().and_then(|s| s.clip(c)).map_or(0, |c| c.start_ms);
                    let (a0, s0) = (start(this, a), start(this, second));
                    this.drag_alone = alone;
                    this.pick_for_drag(second, alone);
                    let x = f32::from(b.origin.x) + HEADER_W + this.x_of(s0) + 100.0;
                    let y = this.track_top(this.seq().and_then(|s| s.find(second)).map_or(0, |f| f.0)).unwrap_or(0.0) + 20.0;
                    this.begin_drag(Drag::Move { clip: second, grab_ms: 0 });
                    this.drag_to(point(px(x), px(y)), cx);
                    this.drag_end(cx);
                    let (a1, s1) = (start(this, a), start(this, second));
                    tracing::info!(way, other_moved = a1 as i64 - a0 as i64, dragged_moved = s1 as i64 - s0 as i64, "CHECK drag one of a linked pair");
                }
                this.set_linkage(true, cx);
            });
        })
        .detach();
    }
}
