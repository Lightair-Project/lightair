//! The edit model (docs/plans/editor-edit-model.md, E1-01): a source viewer (a medium opened
//! from Media, or a timeline clip's by match frame, with its own in and out), the edit strip
//! (insert, overwrite, lift, extract, ripple delete, match frame), and the track headers'
//! source patching and targeting. The edits themselves are `lightair_render::splice`'s; each is
//! one undo step.

use std::sync::{Arc, Mutex};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::seqrender::SequenceRenderer;
use lightair_render::sequence::{Clip, Media, MediaKind, SeqRef, Sequence, TrackKind};
use lightair_render::splice::{Patch, SourceRange, ThreePoint, three_point};

use super::commands::{Cmd, display};
use super::{Done, EditSession, MediaSource, Picture, speaker};
use crate::ui::{self, tok};

/// The source viewer's picture: at most this (it's a small viewer).
const SOURCE_PREVIEW: (u32, u32) = (960, 540);

/// What the source viewer holds and the edit model's choices (the session's, not the project's).
#[derive(Default)]
pub(super) struct SourceUi {
    /// The medium open in the source viewer, where its playhead is.
    pub open: Option<Id>,
    pub playhead: u64,
    /// Each medium's in and out marks (its own time), kept while the Editor is open.
    marks: std::collections::HashMap<Id, (Option<u64>, Option<u64>)>,
    /// The source shown beside the program; the source focused (keys act on it); their places
    /// swapped (⌥S).
    pub side_by_side: bool,
    pub focused: bool,
    pub swapped: bool,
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
    seq.tracks[t].clips.push(Clip::new(m.id, 0, source_len(m)));
    (vec![m.clone()], seq)
}

/// A keycap ("I", "⇧⌫").
pub(super) fn keycap(keys: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(3.))
        .border_1()
        .border_color(tok::border_strong())
        .bg(tok::bg_app())
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tok::text_secondary())
        .child(keys.into())
}

impl EditSession {
    // ------------------------------------------------------------ the source

    /// The medium open in the source viewer.
    pub(super) fn source_media(&self) -> Option<&Media> {
        self.medium(self.src.open?)
    }

    /// Whether keys act on the source (it's open and focused).
    pub(super) fn source_focused(&self) -> bool {
        self.src.focused && self.src.open.is_some()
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
        cx.notify();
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
        self.src.busy = true;
        std::thread::spawn(move || {
            let mut guard = r.lock().unwrap();
            if let Some((media, seq)) = fresh {
                *guard = SequenceRenderer::new_with(SeqRef::new(&media, &seq), Some(SOURCE_PREVIEW)).ok();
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

    /// ⌥S: side by side, the viewers change places; alone, the other one shows.
    pub(super) fn swap_viewers(&mut self, cx: &mut Context<Self>) {
        if self.src.side_by_side {
            self.src.swapped = !self.src.swapped;
        } else {
            self.src.focused = !self.src.focused && self.src.open.is_some();
        }
        cx.notify();
    }

    // ------------------------------------------------------------ patching and targets

    /// The track the source's picture goes on (index), if any.
    pub(super) fn patched_video(&self) -> Option<usize> {
        let seq = self.seq()?;
        match self.src.patch_v {
            None => seq.main_track(),
            Some(id) => seq.tracks.iter().position(|t| Some(t.id) == id && t.kind == TrackKind::Video),
        }
    }

    /// The track the source's sound goes on (index), if any.
    pub(super) fn patched_audio(&self) -> Option<usize> {
        let seq = self.seq()?;
        match self.src.patch_a {
            None => seq.tracks.iter().position(|t| t.kind == TrackKind::Audio),
            Some(id) => seq.tracks.iter().position(|t| Some(t.id) == id && t.kind == TrackKind::Audio),
        }
    }

    /// The targeted tracks (indices): what lift and extract act on.
    pub(super) fn targeted(&self) -> Vec<usize> {
        let Some(seq) = self.seq() else { return Vec::new() };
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
    /// source goes there) and its target box (filled when the track takes lift and extract).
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
        div()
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
            )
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
            self.note = Some("Open a clip in the source viewer first (double-click it in Media)".into());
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
    fn change_keeping_gaps(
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
            Some((media, at)) if self.medium(media).is_some() => {
                if !self.src.side_by_side {
                    self.src.side_by_side = true;
                }
                self.open_source(media, at, cx);
            }
            _ => {
                self.note = Some("No clip under the playhead".into());
                cx.notify();
            }
        }
    }

    // ------------------------------------------------------------ what it looks like

    /// The viewers' controls (beside the canvas tabs): Source / Program, Source viewer (side by
    /// side), the frame rate.
    pub(super) fn viewer_bar(&self, cx: &mut Context<Self>) -> Div {
        let open = self.src.open.is_some();
        let segment = |id: &'static str, label: &'static str, on: bool, source: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .h(px(22.))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(4.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text())))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.focus_source(source, cx)))
        };
        let focused = self.source_focused();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_2()
            .border_b_1()
            .border_color(tok::border())
            .when(open, |d| {
                d.child(
                    div()
                        .flex()
                        .gap_0p5()
                        .p_0p5()
                        .rounded(px(6.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border())
                        .child(segment("ed-view-source", "Source", focused, true, cx))
                        .child(segment("ed-view-program", "Program", !focused, false, cx)),
                )
                .child(div().w(px(1.)).h(px(16.)).bg(tok::border()))
            })
            .child(
                div()
                    .id("ed-side-by-side")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child("Source viewer")
                    .child(ui::switch_small("ed-side-by-side-switch", self.src.side_by_side))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.src.side_by_side = !this.src.side_by_side;
                        cx.notify();
                    })),
            )
            .child(ui::info("ed-side-by-side-hint", "Shows the source beside the program. Double-click a clip in Media to open it there. ⌥S swaps their places."))
            .child(
                div()
                    .id("ed-false-colour")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child("False colour")
                    .child(ui::switch_small("ed-false-colour-switch", self.scopes.link.false_colour()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.scopes.link.false_colour();
                        this.set_false_colour(on, cx);
                    })),
            )
            .child(ui::info(
                "ed-false-colour-hint",
                "Paints the program's brightness in bands: purple crushed, blue near black, green at middle grey, yellow near white, orange and red clipped. Only the viewer changes; exports don't.",
            ))
            .child(div().flex_1())
            .child(self.rate_chip(cx))
    }

    /// The source viewer: its name and length, the picture, the mark bar (its in to out in
    /// blue, the playhead), and its transport with its timecode.
    pub(super) fn source_viewer(&self, framed: bool, cx: &mut Context<Self>) -> AnyElement {
        let m = self.source_media();
        let len = m.map_or(0, source_len);
        let name = m.map_or(String::new(), |m| m.name.clone());
        let (a, b) = self.source_marks();
        let focused = self.source_focused();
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
                .h(px(14.))
                .bg(tok::bg_header())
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
                .child(div().absolute().top_0().bottom_0().left(relative(fp)).w(px(2.)).bg(tok::playhead()))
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
        let button = |id: &'static str,
                      icon: &'static str,
                      tip: &'static str,
                      f: fn(&mut Self, &mut Context<Self>),
                      cx: &mut Context<Self>| {
            ui::icon_button(id, icon, tok::text_secondary()).tooltip(ui::tip(tip)).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.focus_source(true, cx);
                    f(this, cx)
                },
            ))
        };
        let mark = |id: &'static str, label: &'static str, on: bool, cmd: Cmd, cx: &mut Context<Self>| {
            div()
                .id(id)
                .cursor_pointer()
                .child(
                    keycap(label)
                        .when(on, |d| d.bg(tok::info()).text_color(tok::text_inverse()).border_color(tok::info())),
                )
                .tooltip(ui::tip(Self::tip_for(cmd)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.focus_source(true, cx);
                    this.set_source_mark(cmd == Cmd::MarkIn, cx)
                }))
        };
        let playing = self.src.playing.is_some();
        let picture = div()
            .relative()
            .flex_1()
            .min_h_0()
            .bg(rgb(0x000000))
            .overflow_hidden()
            .when_some(self.src.picture.clone(), |d, p| d.child(p.element()))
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
        div()
            .id("ed-source")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(framed, |d| {
                d.m_2()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if focused { tok::info() } else { tok::border() })
                    .bg(tok::bg_panel())
            })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.focus_source(true, cx)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_2()
                    .border_b_1()
                    .border_color(tok::border())
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tok::text_tertiary())
                            .child("SOURCE"),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(name))
                    .when(m.is_some(), |d| {
                        d.child(
                            div()
                                .font_family(crate::ui::MONO)
                                .text_size(px(11.))
                                .text_color(tok::text_secondary())
                                .child(self.tc(len)),
                        )
                    }),
            )
            .child(picture)
            .child(mark_bar)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .h(px(32.))
                    .px_1p5()
                    .child(mark("ed-src-in", "I", a.is_some(), Cmd::MarkIn, cx))
                    .child(button(
                        "ed-src-back",
                        "chevron-left",
                        "Back a frame",
                        |this, cx| this.source_step(-1, cx),
                        cx,
                    ))
                    .child(button(
                        "ed-src-play",
                        if playing { "pause" } else { "play" },
                        "Play or pause the source",
                        |this, cx| this.source_play(cx),
                        cx,
                    ))
                    .child(button(
                        "ed-src-fwd",
                        "chevron-right",
                        "Forward a frame",
                        |this, cx| this.source_step(1, cx),
                        cx,
                    ))
                    .child(mark("ed-src-out", "O", b.is_some(), Cmd::MarkOut, cx))
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family(crate::ui::MONO)
                            .text_size(px(12.))
                            .text_color(tok::text())
                            .child(self.tc(self.src.playhead)),
                    ),
            )
            .into_any_element()
    }

    /// The program viewer's title strip (side by side): its name and length.
    pub(super) fn program_strip(&self) -> Div {
        let len = self.seq().map_or(0, |s| s.duration_ms());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(28.))
            .px_2()
            .border_b_1()
            .border_color(tok::border())
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text_tertiary())
                    .child("PROGRAM"),
            )
            .child(
                div().flex_1().min_w_0().truncate().text_size(px(12.)).child(self.canvas_label().unwrap_or_default()),
            )
            .child(
                div()
                    .font_family(crate::ui::MONO)
                    .text_size(px(11.))
                    .text_color(tok::text_secondary())
                    .child(self.tc(len)),
            )
    }

    /// The edit strip: insert, overwrite, lift, extract, ripple delete and match frame, each
    /// with its keys; the three-point case at its end.
    pub(super) fn edit_strip(&self, cx: &mut Context<Self>) -> Div {
        let source = self.src.open.is_some();
        let marks = self.mark_in().is_some() || self.mark_out().is_some();
        let picked = !self.picked.is_empty();
        let button = |id: &'static str,
                      icon: &'static str,
                      label: &'static str,
                      cmd: Cmd,
                      enabled: bool,
                      hover: Option<bool>,
                      cx: &mut Context<Self>| {
            let keys = display(&cmd.keys());
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .h(px(26.))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(tok::border())
                .bg(tok::bg_raised())
                .text_size(px(12.))
                .when(enabled, |d| d.cursor_pointer().text_color(tok::text()).hover(|d| d.border_color(tok::info())))
                .when(!enabled, |d| d.text_color(tok::text_tertiary()).opacity(0.6))
                .child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary()))
                .child(label)
                .when(keys != "—", |d| d.child(keycap(keys)))
                .tooltip(ui::tip(Self::tip_for(cmd)))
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
        };
        let case = self.three_point_edit().map(|(_, _, c)| c);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .h(px(40.))
            .px_3()
            .border_b_1()
            .border_color(tok::border())
            .child(button("ed-edit-insert", "layers", "Insert", Cmd::Insert, source, Some(true), cx))
            .child(button("ed-edit-overwrite", "arrow-down-to-line", "Overwrite", Cmd::Overwrite, source, Some(false), cx))
            .child(button("ed-edit-lift", "scissors", "Lift", Cmd::Lift, marks || picked, None, cx))
            .child(button("ed-edit-extract", "scissors-line-dashed", "Extract", Cmd::Extract, marks || picked, None, cx))
            .child(button("ed-edit-ripple", "trash", "Ripple delete", Cmd::RippleDelete, marks || picked, None, cx))
            .child(button("ed-edit-match", "search", "Match frame", Cmd::MatchFrame, self.project.is_some(), None, cx))
            .child(div().flex_1())
            .when_some(case, |d, c| {
                d.child(super::frame_time::pill(c.label(), tok::info())).child(ui::info(
                    "ed-three-point-hint",
                    "Set any three of the four marks (source in and out, timeline in and out); the fourth is worked out. With only two, the playhead is the timeline in.",
                ))
            })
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
