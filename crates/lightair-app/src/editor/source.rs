//! The edit model (docs/plans/editor-edit-model.md, E1-01; docs/plans/source-panel.md): the
//! Source panel (a medium opened from Media, or a timeline clip's by match frame, with its own in
//! and out), the edit strip (insert, overwrite, lift, extract, ripple delete, match frame), and
//! the track headers' source patching and targeting, shown while the Source panel is (or always,
//! Settings › Editor). With them hidden, the edits follow what's picked: the picked clip's tracks,
//! else the main picture track and the first sound track. The edits themselves are
//! `lightair_render::splice`'s; each is one undo step.

use std::sync::{Arc, Mutex};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::seqrender::SequenceRenderer;
use lightair_render::sequence::{Clip, Media, MediaKind, SeqRef, Sequence, TrackKind};
use lightair_render::splice::{Patch, SourceRange, ThreePoint, three_point};

use super::commands::Cmd;
use super::{Done, EditSession, MediaSource, Picture, speaker};
use crate::ui::{self, tok};

/// The source's picture until its panel has been measured.
const SOURCE_PREVIEW: (u32, u32) = (960, 540);

/// What the source viewer holds and the edit model's choices (the session's, not the project's).
#[derive(Default)]
pub(super) struct SourceUi {
    /// The medium open in the source viewer, where its playhead is.
    pub open: Option<Id>,
    pub playhead: u64,
    /// Each medium's in and out marks (its own time), kept while the Editor is open.
    marks: std::collections::HashMap<Id, (Option<u64>, Option<u64>)>,
    /// The source focused (keys act on it); the Source panel the tab shown somewhere; Settings ›
    /// Editor's "Always show patching and targeting".
    pub focused: bool,
    pub shown: bool,
    pub always_patching: AlwaysPatching,
    /// Its renderer (made for the medium opened), the medium's one-clip sequence to make it
    /// from, the picture shown, and the frame asked for while one is being made.
    renderer: Arc<Mutex<Option<SequenceRenderer>>>,
    fresh: Option<(Vec<Media>, Sequence)>,
    pub picture: Option<Picture>,
    retired: Option<Picture>,
    busy: bool,
    wanted: Option<u64>,
    /// Playing: from where, since when, its sound; which play is the latest.
    playing: Option<(u64, std::time::Instant, Option<speaker::Speaker>)>,
    play_gen: u64,
    /// Patching: the track the source's picture goes on and the one its sound goes on (`None`:
    /// the default, the main track and the first audio track; `Some(None)`: not used).
    patch_v: Option<Option<Id>>,
    patch_a: Option<Option<Id>>,
    /// The tracks lift and extract act on (`None`: the patched ones).
    targets: Option<Vec<Id>>,
    /// The edit button under the pointer (insert: true; overwrite: false): its result is drawn
    /// on the timeline as a dashed clip.
    pub hover_edit: Option<bool>,
    /// Where the Source panel's picture area is (measured as it's drawn): the picture is fitted
    /// in it at the medium's shape, whatever shape the panel is.
    picture_area: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// The window's scale as the picture area was last drawn, and the frame size the source is
    /// made at (the smallest preview box that covers its area, as the canvas's is).
    area_scale: std::rc::Rc<std::cell::Cell<f32>>,
    preview_box: Option<(u32, u32)>,
}

/// Settings › Editor's "Always show patching and targeting", read when the Editor opens.
pub(super) struct AlwaysPatching(pub bool);

impl Default for AlwaysPatching {
    fn default() -> Self {
        AlwaysPatching(crate::prefs::load_from(&crate::prefs::path()).editor.always_patching)
    }
}

/// A medium's length as a source (a picture lasts five seconds).
fn source_len(m: &Media) -> u64 {
    if m.kind == MediaKind::Image { 5_000 } else { m.duration_ms.max(1) }
}

/// A medium alone on a sequence of the canvas's size and rate: what the source viewer draws.
fn source_doc(m: &Media, canvas: &Sequence) -> (Vec<Media>, Sequence) {
    let mut seq = Sequence::new(canvas.size, 30);
    seq.fps = canvas.fps;
    let t = if m.kind == MediaKind::Audio { 1 } else { 0 };
    let mut clip = Clip::new(m.id, 0, source_len(m));
    // (nor are faces that were blurred live shown)
    clip.effects.extend(lightair_render::face_blur::was_on(m));
    seq.tracks[t].clips.push(clip);
    // (what a privacy cut hid stays hidden here)
    lightair_render::covers::cover_medium(&mut seq, m);
    (vec![m.clone()], seq)
}

impl EditSession {
    // ------------------------------------------------------------ the source

    /// The medium open in the source viewer.
    pub(super) fn source_media(&self) -> Option<&Media> {
        self.medium(self.src.open?)
    }

    /// Whether keys act on the source (it's open, focused, and its panel shows).
    pub(super) fn source_focused(&self) -> bool {
        self.src.focused && self.src.open.is_some() && self.src.shown
    }

    /// The medium open in the source, by name (the Source panel's title).
    pub(super) fn source_name(&self) -> Option<String> {
        self.source_media().map(|m| m.name.clone())
    }

    /// The Source panel shown (its tab the one shown, in the dock or a window of its own) or
    /// not: the track headers show patching and targeting while it is.
    pub(crate) fn source_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.src.shown != shown {
            self.src.shown = shown;
            if !shown {
                self.src.focused = false;
            }
            cx.notify();
        }
    }

    /// Settings › Editor's "Always show patching and targeting" changed.
    pub fn set_always_patching(&mut self, on: bool, cx: &mut Context<Self>) {
        self.src.always_patching.0 = on;
        cx.notify();
    }

    /// Whether the track headers show patching and targeting (and the edits follow them).
    pub(super) fn patching_shown(&self) -> bool {
        self.src.shown || self.src.always_patching.0
    }

    /// The source's in and out marks.
    pub(super) fn source_marks(&self) -> (Option<u64>, Option<u64>) {
        self.src.open.and_then(|m| self.src.marks.get(&m).copied()).unwrap_or_default()
    }

    /// Opens what a Media card holds in the source viewer (added to the project's media first
    /// when it isn't there yet), focused, at `at`.
    pub(super) fn open_in_source(&mut self, source: MediaSource, at: u64, cx: &mut Context<Self>) {
        let media = match source {
            MediaSource::Media(id) => Some(id),
            MediaSource::Part(p) => p.media.clone().map(|m| self.add_source_media(m, cx)),
            MediaSource::Item(item) => {
                let m = super::media_of(&item).into_iter().find_map(|p| p.media);
                m.map(|m| self.add_source_media(m, cx))
            }
            MediaSource::Content(..) | MediaSource::Block(_) => None,
        };
        if let Some(id) = media {
            self.open_source(id, at, cx);
        }
    }

    fn add_source_media(&mut self, m: Media, cx: &mut Context<Self>) -> Id {
        let mut id = m.id;
        self.change_project(|p| id = p.add_media(m), cx);
        id
    }

    /// Opens medium `id` in the source viewer at `at` (its own time), focused.
    pub(super) fn open_source(&mut self, id: Id, at: u64, cx: &mut Context<Self>) {
        let Some(m) = self.medium(id).cloned() else { return };
        let Some(doc) = self.seq().map(|canvas| source_doc(&m, canvas)) else { return };
        self.source_stop(cx);
        if self.src.open != Some(id) {
            self.src.fresh = Some(doc);
            self.src.picture = None;
        }
        self.src.open = Some(id);
        self.src.playhead = self.rate().floor(at.min(source_len(&m)));
        self.src.focused = true;
        self.source_request(self.src.playhead);
        self.want_blur_studies(cx);
        // the Source panel forward: where it is, opened in its place, or in a window of its own
        self.show_pane(super::panels::Pane::Source.name(), cx);
        cx.notify();
    }

    /// The source's frame made again (its faces have been found).
    pub(super) fn source_again(&mut self) {
        if self.src.open.is_some() {
            self.source_request(self.src.playhead);
        }
    }

    /// The source's frame at `t` (its own time), made on a thread.
    fn source_request(&mut self, t: u64) {
        self.src.wanted = Some(t);
        self.source_pump();
    }

    pub(super) fn source_pump(&mut self) {
        if self.src.busy {
            return;
        }
        let Some(t) = self.src.wanted.take() else { return };
        let (r, tx, fresh) = (self.src.renderer.clone(), self.tx.clone(), self.src.fresh.take());
        let preview = self.src.preview_box.unwrap_or(SOURCE_PREVIEW);
        self.src.busy = true;
        std::thread::spawn(move || {
            let mut guard = r.lock().unwrap();
            if let Some((media, seq)) = fresh {
                *guard = SequenceRenderer::new_with(SeqRef::new(&media, &seq), Some(preview)).ok();
            } else if let Some(r) = guard.as_mut() {
                r.set_preview(Some(preview));
            }
            let picture = guard.as_mut().and_then(|r| {
                let size = r.out_size();
                Picture::of(r.shown(t), size)
            });
            let _ = tx.send(Done::SourceFrame(picture));
        });
    }

    /// The source's frame came.
    pub(super) fn source_frame(&mut self, picture: Option<Picture>) {
        self.src.busy = false;
        if let Some(p) = picture {
            let last = self.src.picture.replace(p);
            self.src.retired = last;
        }
        self.source_pump();
    }

    /// The source's playhead to `t` (its own time, on a frame).
    pub(super) fn source_seek(&mut self, t: u64, cx: &mut Context<Self>) {
        let Some(len) = self.source_media().map(source_len) else { return };
        self.source_stop(cx);
        self.src.playhead = self.rate().snap(t.min(len));
        self.source_request(self.src.playhead);
        cx.notify();
    }

    /// The source's playhead by frames.
    pub(super) fn source_step(&mut self, frames: i64, cx: &mut Context<Self>) {
        let t = self.rate().step(self.src.playhead, frames);
        self.source_seek(t, cx);
    }

    /// Plays the source from its playhead with its sound (again: stops).
    pub(super) fn source_play(&mut self, cx: &mut Context<Self>) {
        if self.src.playing.is_some() {
            self.source_stop(cx);
            return;
        }
        let Some(m) = self.source_media().cloned() else { return };
        let Some((media, seq)) = self.seq().map(|canvas| source_doc(&m, canvas)) else { return };
        let len = source_len(&m);
        if self.src.playhead + 100 >= len {
            self.src.playhead = 0;
        }
        let speaker = speaker::Speaker::start(SeqRef::new(&media, &seq), self.src.playhead);
        if let Some(s) = &speaker {
            s.clock().start();
        }
        self.src.playing = Some((self.src.playhead, std::time::Instant::now(), speaker));
        self.src.play_gen += 1;
        let generation = self.src.play_gen;
        let frame = std::time::Duration::from_secs_f64(1.0 / self.rate().fps().clamp(1.0, 240.0));
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(frame).await;
                let go = this.update(cx, |this, cx| this.source_tick(generation, cx)).unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn source_tick(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if generation != self.src.play_gen {
            return false;
        }
        let Some((from, since, speaker)) = &self.src.playing else { return false };
        let heard = speaker.as_ref().and_then(|s| s.clock().heard_ms());
        let t = from + heard.unwrap_or(since.elapsed().as_millis() as u64);
        let len = self.source_media().map_or(0, source_len);
        let t = self.rate().floor(t.min(len));
        if t != self.src.playhead {
            self.src.playhead = t;
            self.source_request(t);
            cx.notify();
        }
        if t >= self.rate().floor(len) {
            self.source_stop(cx);
            return false;
        }
        true
    }

    pub(super) fn source_stop(&mut self, cx: &mut Context<Self>) {
        if self.src.playing.take().is_some() {
            self.src.play_gen += 1;
            cx.notify();
        }
    }

    /// The source's in (or out) mark at its playhead; again where it is, it goes.
    pub(super) fn set_source_mark(&mut self, inward: bool, cx: &mut Context<Self>) {
        let Some(id) = self.src.open else { return };
        let t = self.src.playhead;
        let (mut a, mut b) = self.src.marks.get(&id).copied().unwrap_or_default();
        let mark = if inward { &mut a } else { &mut b };
        *mark = if *mark == Some(t) { None } else { Some(t) };
        if let (Some(x), Some(y)) = (a, b)
            && y <= x
        {
            if inward {
                b = None;
            } else {
                a = None;
            }
        }
        self.src.marks.insert(id, (a, b));
        cx.notify();
    }

    /// The playhead to the in (or out) mark, of the source when it's focused, else of the
    /// timeline.
    pub(super) fn go_to_mark(&mut self, inward: bool, cx: &mut Context<Self>) {
        if self.source_focused() {
            let (a, b) = self.source_marks();
            if let Some(t) = if inward { a } else { b } {
                self.source_seek(t, cx);
            }
        } else if let Some(t) = if inward { self.mark_in() } else { self.mark_out() } {
            self.seek(t, cx);
        }
    }

    /// Focus to the source or the program (keys act on it).
    pub(super) fn focus_source(&mut self, on: bool, cx: &mut Context<Self>) {
        let on = on && self.src.open.is_some();
        if self.src.focused != on {
            self.src.focused = on;
            cx.notify();
        }
    }

    // ------------------------------------------------------------ patching and targets

    /// The track the source's picture goes on (index), if any.
    pub(super) fn patched_video(&self) -> Option<usize> {
        let seq = self.seq()?;
        if !self.patching_shown() {
            return self.picked_track(TrackKind::Video).or_else(|| seq.main_track());
        }
        match self.src.patch_v {
            None => seq.main_track(),
            Some(id) => seq.tracks.iter().position(|t| Some(t.id) == id && t.kind == TrackKind::Video),
        }
    }

    /// The track the source's sound goes on (index), if any.
    pub(super) fn patched_audio(&self) -> Option<usize> {
        let seq = self.seq()?;
        if !self.patching_shown() {
            return self.picked_track(TrackKind::Audio).or_else(|| {
                seq.tracks.iter().position(|t| t.kind == TrackKind::Audio && !t.locked && !t.captions)
            });
        }
        match self.src.patch_a {
            None => seq.tracks.iter().position(|t| t.kind == TrackKind::Audio),
            Some(id) => seq.tracks.iter().position(|t| Some(t.id) == id && t.kind == TrackKind::Audio),
        }
    }

    /// With patching hidden: the track of `kind` a picked clip (or a clip linked to it) is on.
    fn picked_track(&self, kind: TrackKind) -> Option<usize> {
        let seq = self.seq()?;
        let picked = self.picked_with_links();
        seq.tracks.iter().position(|t| {
            t.kind == kind && !t.locked && !t.captions && t.clips.iter().any(|c| picked.contains(&c.id))
        })
    }

    /// The targeted tracks (indices): what lift and extract act on. With targeting hidden: every
    /// unlocked track, or only the picked clips' tracks.
    pub(super) fn targeted(&self) -> Vec<usize> {
        let Some(seq) = self.seq() else { return Vec::new() };
        if !self.patching_shown() {
            let picked = self.picked_with_links();
            let usable = |t: &lightair_render::sequence::Track| !t.locked && !t.captions;
            let on_picked: Vec<usize> = seq
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| usable(t) && t.clips.iter().any(|c| picked.contains(&c.id)))
                .map(|(i, _)| i)
                .collect();
            if !on_picked.is_empty() {
                return on_picked;
            }
            return seq.tracks.iter().enumerate().filter(|(_, t)| usable(t)).map(|(i, _)| i).collect();
        }
        match &self.src.targets {
            None => [self.patched_video(), self.patched_audio()].into_iter().flatten().collect(),
            Some(ids) => seq.tracks.iter().enumerate().filter(|(_, t)| ids.contains(&t.id)).map(|(i, _)| i).collect(),
        }
    }

    fn toggle_patch(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(t) = self.seq().and_then(|s| s.tracks.get(ti)) else { return };
        let (id, kind) = (t.id, t.kind);
        let now = if kind == TrackKind::Video { self.patched_video() } else { self.patched_audio() };
        let next = if now == Some(ti) { Some(None) } else { Some(Some(id)) };
        if kind == TrackKind::Video {
            self.src.patch_v = next;
        } else {
            self.src.patch_a = next;
        }
        cx.notify();
    }

    fn toggle_target(&mut self, ti: usize, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let mut ids: Vec<Id> = self.targeted().into_iter().filter_map(|i| seq.tracks.get(i).map(|t| t.id)).collect();
        let Some(id) = seq.tracks.get(ti).map(|t| t.id) else { return };
        if let Some(i) = ids.iter().position(|x| *x == id) {
            ids.remove(i);
        } else {
            ids.push(id);
        }
        self.src.targets = Some(ids);
        cx.notify();
    }

    /// A track header's source patch box (V on a video track, A on a sound track; blue when the
    /// source goes there) and its target box (filled when the track takes lift and extract), with
    /// the gap after them; shown while the Source panel is, or always (Settings › Editor).
    pub(super) fn patch_boxes(
        &self,
        ti: usize,
        track: &lightair_render::sequence::Track,
        cx: &mut Context<Self>,
    ) -> Div {
        let patched = match track.kind {
            TrackKind::Video => self.patched_video() == Some(ti),
            TrackKind::Audio => self.patched_audio() == Some(ti),
        };
        let targeted = self.targeted().contains(&ti);
        let letter = if track.kind == TrackKind::Video { "V" } else { "A" };
        let boxed = |id: (&'static str, usize)| {
            div()
                .id(id)
                .flex_none()
                .size(px(18.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(10.))
                .font_weight(FontWeight::SEMIBOLD)
        };
        let usable = !track.locked && !track.captions;
        // shown while the Source panel is (or always): they grow in and shrink away with it
        let now = std::time::Instant::now();
        let eased = ui::motion::remembered(&"ed-patch-boxes".into(), if self.patching_shown() { 1.0 } else { 0.0 }, now);
        let (k, moving) = (eased.value(now), eased.moving(now));
        const NATURAL: f32 = 18.0 * 2.0 + 2.0 + 4.0;
        if k <= 0.001 && !moving {
            return div();
        }
        let boxes = div()
            .flex()
            .flex_none()
            .gap_0p5()
            .child(
                boxed(("ed-patch", ti))
                    .when(patched && usable, |d| d.bg(tok::info()).text_color(tok::text_inverse()))
                    .when(!patched || !usable, |d| {
                        d.border_1().border_color(tok::border_strong()).text_color(tok::text_tertiary())
                    })
                    .child(letter)
                    .tooltip(ui::tip(if track.kind == TrackKind::Video {
                        "Source picture goes here"
                    } else {
                        "Source sound goes here"
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_patch(ti, cx))),
            )
            .child(
                boxed(("ed-target", ti))
                    .when(targeted && usable, |d| {
                        d.bg(tok::bg_selected()).border_1().border_color(tok::text_secondary())
                    })
                    .when(!targeted || !usable, |d| d.border_1().border_color(tok::border()))
                    .child(ui::icon("crosshair").size(px(11.)).text_color(if targeted && usable {
                        tok::text()
                    } else {
                        tok::text_tertiary()
                    }))
                    .tooltip(ui::tip("Targeted: lift and extract act on it"))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_target(ti, cx))),
            );
        div()
            .flex()
            .flex_none()
            .overflow_hidden()
            .w(px(NATURAL * k))
            .child(div().flex().flex_none().w(px(NATURAL)).pr(px(4.)).child(boxes))
            .child(div().absolute().child(ui::motion::ticking(moving)))
    }

    // ------------------------------------------------------------ the edits

    /// What an insert or overwrite would do now: the source's stretch, where it goes, and the
    /// three-point case.
    pub(super) fn three_point_edit(&self) -> Option<(SourceRange, u64, ThreePoint)> {
        let m = self.source_media()?;
        let (si, so) = self.source_marks();
        let (sin, sout, at, case) = three_point(si, so, source_len(m), self.mark_in(), self.mark_out(), self.playhead)?;
        let rate = self.rate();
        let at = rate.snap(at);
        // a whole number of frames
        let frames = rate.frames_in(sout - sin).max(1);
        let sout = sin + rate.span(rate.nearest_frame(at), frames);
        Some((SourceRange { media: m.id, in_ms: sin, out_ms: sout }, at, case))
    }

    /// Insert (`,`) or overwrite (`.`): the source's marked stretch onto the patched tracks at
    /// the timeline's in (or the playhead), as the three-point rule works it out. The playhead
    /// goes to the end of what was put; the timeline's marks are used up.
    pub(super) fn source_edit(&mut self, insert: bool, cx: &mut Context<Self>) {
        let Some((src, at, _)) = self.three_point_edit() else {
            self.note = Some("Open a clip in Source first (double-click it in Media)".into());
            cx.notify();
            return;
        };
        let patch = Patch { video: self.patched_video(), audio: self.patched_audio() };
        if patch.video.is_none() && patch.audio.is_none() {
            self.note = Some("Patch a track first: click V or A in its header".into());
            cx.notify();
            return;
        }
        let mut made = Vec::new();
        self.change(
            |s| {
                made = if insert { s.insert_source(at, src, patch) } else { s.overwrite_source(at, src, patch) };
                s.range = None;
            },
            cx,
        );
        if !made.is_empty() {
            self.picked = made.clone();
            self.selected = made.first().copied();
            self.seek(at + src.len_ms(), cx);
        }
    }

    /// Lift (`;`) or extract (`'`): the stretch between the timeline's in and out taken off the
    /// targeted tracks, the gap left or closed. With no marks: the picked clips (deleted, or
    /// ripple deleted).
    pub(super) fn lift_or_extract(&mut self, extract: bool, cx: &mut Context<Self>) {
        let (a, b) = (self.mark_in(), self.mark_out());
        if a.is_none() && b.is_none() {
            if extract {
                self.ripple_delete(cx);
            } else {
                self.delete_picked_keeping_gaps(cx);
            }
            return;
        }
        let end = self.seq().map_or(0, |s| s.duration_ms());
        let (a, b) = (a.unwrap_or(0), b.unwrap_or(end));
        let targets = self.targeted();
        if targets.is_empty() {
            self.note = Some("Target a track first: click its target in its header".into());
            cx.notify();
            return;
        }
        self.pick_only(None);
        let changed = self.change_keeping_gaps(
            |s| {
                if extract {
                    s.extract(a, b, &targets);
                } else {
                    s.lift(a, b, &targets);
                }
                s.range = None;
            },
            cx,
        );
        if changed {
            self.seek(a, cx);
        }
    }

    /// The picked clips taken away, the gaps left (the magnet doesn't close them).
    fn delete_picked_keeping_gaps(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_with_links();
        if picked.is_empty() {
            return;
        }
        self.pick_only(None);
        self.change_keeping_gaps(
            |s| {
                for c in picked {
                    s.remove(c);
                }
            },
            cx,
        );
    }

    /// Ripple delete (`⇧⌫`): the picked clips taken away and the gaps closed; with none
    /// picked, extract between the marks.
    pub(super) fn ripple_delete(&mut self, cx: &mut Context<Self>) {
        let picked = self.picked_with_links();
        // a stretch picked on the Pointer lane: ⇧⌫ shows the pointer there again
        if picked.is_empty() && self.show_picked_pointer(cx) {
            return;
        }
        if picked.is_empty() {
            if self.mark_in().is_some() || self.mark_out().is_some() {
                self.lift_or_extract(true, cx);
            }
            return;
        }
        let at = picked.iter().filter_map(|c| self.seq()?.clip(*c)).map(|c| c.start_ms).min().unwrap_or(self.playhead);
        self.pick_only(None);
        if self.change_keeping_gaps(
            |s| {
                s.ripple_delete(&picked);
            },
            cx,
        ) {
            self.seek(at, cx);
        }
    }

    /// A change as one undo step that leaves gaps where it made them (lift: the magnet doesn't
    /// close them). Whether anything changed.
    pub(super) fn change_keeping_gaps(
        &mut self,
        f: impl FnOnce(&mut lightair_render::sequence::SeqMut),
        cx: &mut Context<Self>,
    ) -> bool {
        if self.read_only() {
            self.refuse_read_only(cx);
            return false;
        }
        let changed = self.model.apply_keeping_gaps(f);
        if changed {
            self.settle(cx);
        }
        changed
    }

    /// Match frame (`F`): from the program, the clip under the playhead (the picked one, else
    /// the top targeted picture) opened in the source at the same frame; from the source, the
    /// timeline's playhead to where that frame of it is used.
    pub(super) fn match_frame(&mut self, cx: &mut Context<Self>) {
        if self.source_focused() {
            let (Some(id), t) = (self.src.open, self.src.playhead) else { return };
            let found = self.seq().and_then(|s| {
                s.tracks.iter().flat_map(|tr| tr.clips.iter()).find_map(|c| {
                    (c.media == id && c.content.is_none() && t >= c.in_ms && t < c.out_ms)
                        .then(|| c.start_ms + c.rel_of((t - c.in_ms) as f64).round() as u64)
                })
            });
            match found {
                Some(at) => {
                    self.focus_source(false, cx);
                    self.seek(at, cx);
                }
                None => {
                    self.note = Some("That frame isn't on the timeline".into());
                    cx.notify();
                }
            }
            return;
        }
        let t = self.playhead;
        let clip = self.seq().and_then(|s| {
            let picked = self
                .selected
                .and_then(|id| s.clip(id))
                .filter(|c| c.start_ms <= t && t < c.end_ms() && c.content.is_none());
            picked
                .or_else(|| {
                    let targets = self.targeted();
                    s.tracks
                        .iter()
                        .enumerate()
                        .filter(|(i, tr)| {
                            tr.kind == TrackKind::Video && !tr.hidden && (targets.is_empty() || targets.contains(i))
                        })
                        .chain(s.tracks.iter().enumerate().filter(|(_, tr)| tr.kind == TrackKind::Audio))
                        .find_map(|(_, tr)| {
                            tr.clips.iter().find(|c| {
                                c.start_ms <= t && t < c.end_ms() && c.content.is_none() && c.compound.is_none()
                            })
                        })
                })
                .map(|c| (c.media, c.source_held(t)))
        });
        match clip {
            Some((media, at)) if self.medium(media).is_some() => self.open_source(media, at, cx),
            _ => {
                self.note = Some("No clip under the playhead".into());
                cx.notify();
            }
        }
    }

    // ------------------------------------------------------------ what it looks like

    /// The canvas's controls (beside its tabs): the viewer's menu (false colour, the frame
    /// rate).
    pub(super) fn viewer_bar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_2()
            .border_b_1()
            .border_color(tok::border())
            .child(div().flex_1())
            .child(self.view_menu(cx))
    }

    /// The Source panel (docs/plans/source-panel.md): the picture, the mark bar (its in to out
    /// in blue, the playhead), and its transport as the canvas's is: its timecode, in, back a
    /// frame, play, forward a frame, out, and the marked length in blue. A click in it puts the
    /// keys on the source.
    pub(super) fn source_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (area, scale) = (self.src.picture_area.clone(), self.src.area_scale.clone());
        // made at a size that covers its area (a bigger panel or window: made bigger)
        if let Some(bd) = area.get() {
            let k = scale.get().max(1.0);
            let (w, h) = (f32::from(bd.size.width) * k, f32::from(bd.size.height) * k);
            let fits = super::PREVIEW_BOXES.iter().copied().find(|b| b.0 as f32 >= w && b.1 as f32 >= h).or(Some((3840, 2160)));
            if fits != self.src.preview_box {
                self.src.preview_box = fits;
                if self.src.open.is_some() && self.src.playing.is_none() {
                    self.source_request(self.src.playhead);
                }
            }
        }
        let m = self.source_media();
        let len = m.map_or(0, source_len);
        let (a, b) = self.source_marks();
        let bar = std::rc::Rc::new(std::cell::RefCell::new(None::<Bounds<Pixels>>));
        let frac = |t: u64| if len == 0 { 0.0 } else { (t as f32 / len as f32).clamp(0.0, 1.0) };
        let (fa, fb, fp) = (frac(a.unwrap_or(0)), frac(b.unwrap_or(len)), frac(self.src.playhead));
        let scrub = |this: &mut Self, x: Pixels, bounds: Option<Bounds<Pixels>>, cx: &mut Context<Self>| {
            let Some(bd) = bounds else { return };
            let f = (f32::from(x - bd.origin.x) / f32::from(bd.size.width).max(1.0)).clamp(0.0, 1.0);
            let len = this.source_media().map_or(0, source_len);
            this.focus_source(true, cx);
            this.source_seek((f as f64 * len as f64) as u64, cx);
        };
        let mark_bar = {
            let (b1, b2, b3) = (bar.clone(), bar.clone(), bar.clone());
            div()
                .id("ed-source-bar")
                .relative()
                .flex_none()
                .h(px(10.))
                .mx_3()
                .rounded(px(3.))
                .bg(tok::bg_app())
                .cursor_pointer()
                .child(canvas(move |bd, _, _| *b1.borrow_mut() = Some(bd), |_, _, _, _| {}).absolute().size_full())
                .when(a.is_some() || b.is_some(), |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(fa))
                            .w(relative((fb - fa).max(0.0)))
                            .bg(tok::info().opacity(0.35))
                            .when(a.is_some(), |d| d.border_l_2().border_color(tok::info()))
                            .when(b.is_some(), |d| d.border_r_2().border_color(tok::info())),
                    )
                })
                .when(m.is_some(), |d| {
                    d.child(div().absolute().top(px(-2.)).bottom(px(-2.)).left(relative(fp)).w(px(2.)).bg(tok::playhead()))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let bd = *b2.borrow();
                        scrub(this, ev.position.x, bd, cx)
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        let bd = *b3.borrow();
                        scrub(this, ev.position.x, bd, cx)
                    }
                }))
        };
        // the canvas's transport, for the source: the same buttons and spacing
        let button = |id: &'static str, icon: &'static str, on: bool, tip: &'static str, f: fn(&mut Self, &mut Context<Self>), cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()))
                .hover(|d| d.bg(tok::bg_raised()))
                .child(ui::icon(icon).size(px(16.)).text_color(if on { tok::text() } else { tok::text_secondary() }))
                .tooltip(ui::tip(tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.focus_source(true, cx);
                    f(this, cx)
                }))
        };
        let playing = self.src.playing.is_some();
        let play = div()
            .id("ed-src-play")
            .mx_1()
            .w(px(40.))
            .h(px(30.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(tok::text())
            .hover(|d| d.opacity(0.9))
            .child(ui::icon(if playing { "pause" } else { "play" }).size(px(16.)).text_color(tok::bg_app()))
            .tooltip(ui::tip("Play or pause the source (Space, with the source focused)"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.focus_source(true, cx);
                this.source_play(cx)
            }));
        let marked = a.zip(b).map(|(a, b)| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .px_2()
                .py_0p5()
                .rounded(px(5.))
                .bg(tok::info().opacity(0.14))
                .text_color(tok::info())
                .font_family(crate::ui::MONO)
                .text_size(px(11.5))
                .child(ui::icon("lightair-mark-in").size(px(12.)).text_color(tok::info()))
                .child(self.tc(b.saturating_sub(a)))
                .child(ui::icon("lightair-mark-out").size(px(12.)).text_color(tok::info()))
        });
        // the picture fitted in its area at the medium's shape (measured as it's drawn; a new size
        // draws again)
        let fitted = area.get().zip(m.filter(|m| m.width > 0 && m.height > 0)).map(|(bd, m)| {
            let (w, h) = (f32::from(bd.size.width), f32::from(bd.size.height));
            let aspect = m.width as f32 / m.height as f32;
            let (fw, fh) = if w / h.max(1.0) > aspect { (h * aspect, h) } else { (w, w / aspect) };
            ((w - fw) / 2.0, (h - fh) / 2.0, fw, fh)
        });
        let picture = div()
            .relative()
            .flex_1()
            .min_h_0()
            .m_2()
            .rounded(px(6.))
            .bg(rgb(0x000000))
            .overflow_hidden()
            .child(
                canvas(
                    move |bd, window, _| {
                        scale.set(window.scale_factor());
                        if area.get() != Some(bd) {
                            area.set(Some(bd));
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(self.src.picture.clone(), |d, p| match fitted {
                Some((x, y, w, h)) => {
                    d.child(div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h)).child(p.element()))
                }
                None => d.child(p.element()),
            })
            .when(m.is_none(), |d| {
                d.flex().items_center().justify_center().child(
                    div().text_size(px(12.)).text_color(tok::text_tertiary()).child("Double-click a clip in Media"),
                )
            })
            .when(m.is_some_and(|m| m.kind == MediaKind::Audio), |d| {
                d.flex()
                    .items_center()
                    .justify_center()
                    .child(ui::icon("audio-lines").size(px(28.)).text_color(tok::text_tertiary()))
            });
        let timecode = div()
            .whitespace_nowrap()
            .truncate()
            .font_family(crate::ui::MONO)
            .text_size(px(12.))
            .text_color(if m.is_some() { tok::text() } else { tok::text_tertiary() })
            .child(self.tc(self.src.playhead));
        div()
            .id("ed-source")
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.focus_source(true, cx)))
            .child(picture)
            .child(mark_bar)
            // the timecode left, the transport centred on the row, the marked length right
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(44.))
                    .px_3()
                    .child(div().flex_1().min_w_0().child(timecode))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_0p5()
                            .child(button("ed-src-in", "lightair-mark-in", a.is_some(), "Source in (I)", |this, cx| this.set_source_mark(true, cx), cx))
                            .child(button("ed-src-back", "chevron-left", false, "Back a frame", |this, cx| this.source_step(-1, cx), cx))
                            .child(play)
                            .child(button("ed-src-fwd", "chevron-right", false, "Forward a frame", |this, cx| this.source_step(1, cx), cx))
                            .child(button("ed-src-out", "lightair-mark-out", b.is_some(), "Source out (O)", |this, cx| this.set_source_mark(false, cx), cx)),
                    )
                    .child(div().flex().flex_1().min_w_0().justify_end().children(marked)),
            )
            .into_any_element()
    }

    /// The timeline bar's edit buttons (editor/tools.rs): insert, overwrite, lift, extract and
    /// ripple delete, icons of Lightair's own, each with its name and keys in its tooltip; dimmed
    /// when it can't run. Insert and overwrite show where they'd go while the pointer is on them.
    pub(super) fn edit_buttons(&self, cx: &mut Context<Self>) -> Div {
        let source = self.src.open.is_some();
        let marks = self.mark_in().is_some() || self.mark_out().is_some();
        let picked = !self.picked.is_empty();
        let mut row = div().flex().items_center().gap_0p5();
        for (id, icon, cmd, enabled, hover) in [
            ("ed-edit-insert", "lightair-insert", Cmd::Insert, source, Some(true)),
            ("ed-edit-overwrite", "lightair-overwrite", Cmd::Overwrite, source, Some(false)),
            ("ed-edit-lift", "lightair-lift", Cmd::Lift, marks || picked, None),
            ("ed-edit-extract", "lightair-extract", Cmd::Extract, marks || picked, None),
            ("ed-edit-ripple", "lightair-ripple-delete", Cmd::RippleDelete, marks || picked, None),
        ] {
            row = row.child(self.edit_button(id, icon, cmd, enabled, hover, cx));
        }
        row
    }

    /// Match frame's button, and the three-point case while marks make one.
    pub(super) fn match_frame_button(&self, cx: &mut Context<Self>) -> Div {
        let case = self.three_point_edit().map(|(_, _, c)| c);
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .child(self.edit_button("ed-edit-match", "lightair-match-frame", Cmd::MatchFrame, self.project.is_some(), None, cx))
            .when_some(case, |d, c| {
                d.child(super::frame_time::pill(c.label(), tok::info())).child(ui::info(
                    "ed-three-point-hint",
                    "Set any three of the four marks (source in and out, timeline in and out); the fourth is worked out. With only two, the playhead is the timeline in.",
                ))
            })
    }

    fn edit_button(&self, id: &'static str, icon: &'static str, cmd: Cmd, enabled: bool, hover: Option<bool>, cx: &mut Context<Self>) -> Stateful<Div> {
        ui::icon_button(id, icon, if enabled { tok::text_secondary() } else { tok::text_tertiary() })
            .tooltip(ui::tip(Self::tip_for(cmd)))
            .when(!enabled, |d| d.opacity(0.5).cursor_default())
            .when_some(hover.filter(|_| enabled), |d, insert| {
                d.on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    let next = over.then_some(insert);
                    if this.src.hover_edit != next {
                        this.src.hover_edit = next;
                        cx.notify();
                    }
                }))
            })
            .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| this.run(cmd, cx))))
    }

    /// The dashed clip an insert or overwrite would put on track `ti` (while its button is under
    /// the pointer).
    pub(super) fn edit_ghost(&self, ti: usize) -> Option<AnyElement> {
        let insert = self.src.hover_edit?;
        if Some(ti) != self.patched_video() && Some(ti) != self.patched_audio() {
            return None;
        }
        let (src, at, _) = self.three_point_edit()?;
        let left = self.x_of(at);
        let width = (src.len_ms() as f32 / 1000.0 * self.pps()).max(4.0);
        let name = self.source_media().map_or(String::new(), |m| m.name.clone());
        Some(
            div()
                .absolute()
                .top(px(4.))
                .bottom(px(4.))
                .left(px(left))
                .w(px(width))
                .rounded(px(4.))
                .border_2()
                .border_dashed()
                .border_color(rgba(0xFFFFFFC0))
                .bg(rgba(0xFFFFFF14))
                .px_1p5()
                .text_size(px(10.))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(format!("{name} · {}", if insert { "insert" } else { "overwrite" }))
                .into_any_element(),
        )
    }

    /// With the source focused, the inspector shows its marks.
    pub(super) fn source_inspector(&self) -> Option<(AnyElement, Div)> {
        if !self.source_focused() {
            return None;
        }
        let m = self.source_media()?;
        let (a, b) = self.source_marks();
        let len = source_len(m);
        let head = self.inspector_head("clapperboard", m.name.clone(), format!("Source · {}", self.tc(len)));
        let row = |label: &'static str, value: String, hint: Option<&'static str>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(28.))
                .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(label))
                .child(div().font_family(crate::ui::MONO).text_size(px(12.)).text_color(tok::text()).child(value))
                .when_some(hint, |d, h| d.child(ui::info(SharedString::from(format!("ed-src-hint-{label}")), h)))
        };
        let (from, to) = (a.unwrap_or(0), b.unwrap_or(len));
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_4()
            .child(super::looks::heading("SOURCE MARKS"))
            .child(row("In", a.map_or("—".into(), |t| self.tc(t)), Some("The first frame taken from the source (I)")))
            .child(row("Out", b.map_or("—".into(), |t| self.tc(t)), Some("Where the source stops being taken (O)")))
            .child(row("Length", self.tc(to.saturating_sub(from)), None));
        Some((head, body))
    }
}
