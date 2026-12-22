//! A raw recording's scenes on the timeline (`lightair_render::scene_clips`): each clip with a small
//! picture of how the scene is laid out, its name and its frames; opened by a double-click, on the
//! timeline or on something of it in the player, with what was clicked picked; inside, the show's clock,
//! what's before and after dimmed, and the recording's sound under it, to look at.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui_kit::prelude::*;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::scene_clips;
use lightair_render::seqrender::{SequenceRenderer, Shown};
use lightair_render::sequence::{Canvas, Clip, SeqRef, Sequence, TakeRole, TrackKind};

use super::speed::Strip;
use super::{Done, EditSession, HEADER_W, Owned, RULER_H};
use crate::ui::tok;

/// A scene's clip.
pub(super) const COLOUR: u32 = 0x0F6E6E;
/// The sound's row inside a scene.
const SOUND_H: f32 = 36.0;
/// How many pictures a scene's strip has at most, and how high they're made.
const ALONG: u64 = 24;
/// Points of a scene's clip to each of its pictures: under half a tile, so every tile shows the picture
/// of its own moment, not the one before.
const APART: f32 = 22.0;
const STRIP_H: u32 = 80;

impl super::model::Model {
    /// Inside a scene: the canvas it's on, and its clip there.
    pub(super) fn outer_scene(&self) -> Option<(&Sequence, &Clip)> {
        let p = self.project.as_ref()?;
        let outer = &p.canvas(*self.compound_trail.last()?)?.sequence;
        let clip = outer
            .tracks
            .iter()
            .flat_map(|t| &t.clips)
            .find(|c| c.is_scene() && c.compound == Some(self.canvas))?;
        Some((outer, clip))
    }

    /// The sequence the recording's sound is on: the canvas's own, also inside one of its scenes.
    pub(super) fn sound_seq(&self) -> Option<&Sequence> {
        self.outer_scene().map(|(outer, _)| outer).or_else(|| self.seq())
    }

    /// What's heard of the sequence shown: inside a scene, with the recording's sound under it.
    pub(super) fn heard<R>(&self, f: impl FnOnce(SeqRef<'_>) -> Option<R>) -> Option<R> {
        if self.outer_scene().is_some() {
            return f(self.owned()?.view());
        }
        f(self.view()?)
    }

    /// How much later the show's clock is than the sequence shown: a scene's keeps the show's.
    pub(super) fn clock_from(&self) -> i64 {
        self.outer_scene().map_or(0, |(_, c)| c.start_ms as i64 - (c.in_ms as f64 / c.speed.max(0.05) as f64) as i64)
    }
}

/// A small picture of how `scene` is laid out: a box for each picture in it.
pub(super) fn glyph(scene: &Canvas, at: u64, size: f32) -> Div {
    let seq = &scene.sequence;
    let (w, h) = (seq.size.0.max(1) as f32, seq.size.1.max(1) as f32);
    // (as wide as asked, or as high as a wide one would be nearly square)
    let size = size.min(size * 0.8 * w / h).max(5.0);
    let high = (size * h / w).max(5.0);
    let clips = seq.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video && !t.hidden);
    let mut boxes: Vec<(f32, f32, f32, f32, bool)> = clips
        .filter_map(|t| t.clips.iter().find(|c| c.start_ms <= at && at < c.end_ms()))
        .filter(|c| c.cover.is_none())
        .filter_map(|c| {
            let o = c.was.as_ref()?;
            let by = if o.scale > 0.0 { c.transform.scale / o.scale } else { 1.0 };
            let (bw, bh) = (o.size.0 * by, o.size.1 * by);
            let (x, y) = (0.5 + c.transform.x / w - bw / 2.0, 0.5 + c.transform.y / h - bh / 2.0);
            Some((x, y, bw, bh, c.role == Some(TakeRole::Camera)))
        })
        .collect();
    // (what's behind everything says nothing, unless it's all there is)
    if boxes.len() > 1 {
        boxes.retain(|b| b.4 || b.2 * b.3 < 0.9);
    }
    let inner = (size - 2.0, high - 2.0);
    div()
        .relative()
        .flex_none()
        .w(px(size))
        .h(px(high))
        .rounded(px(2.))
        .border_1()
        .border_color(rgba(0xFFFFFFD0))
        .overflow_hidden()
        .children(boxes.into_iter().take(6).map(move |(x, y, bw, bh, camera)| {
            let (l, t) = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
            let (r, b) = ((x + bw).clamp(0.0, 1.0), (y + bh).clamp(0.0, 1.0));
            div()
                .absolute()
                .left(px(l * inner.0))
                .top(px(t * inner.1))
                .w(px(((r - l) * inner.0).max(1.0)))
                .h(px(((b - t) * inner.1).max(1.0)))
                .bg(rgba(if camera { 0xFFFFFFFF } else { 0xFFFFFF70 }))
        }))
}

impl EditSession {
    /// For checks: the timeline's tracks scrolled this far down.
    pub fn check_tracks(&mut self, down: f32, cx: &mut Context<Self>) {
        self.scroll_y = down;
        cx.notify();
    }

    /// The small picture for scene clip `c`.
    pub(super) fn scene_glyph(&self, c: &Clip, size: f32) -> Option<Div> {
        let k = c.is_scene().then_some(c.compound).flatten().and_then(|id| self.project.as_ref()?.compound(id))?;
        Some(glyph(k, c.in_ms.midpoint(c.out_ms), size))
    }

    /// Opens scene clip `clip`, with `inner` of it picked when something in it was clicked; the playhead
    /// stays at the same moment of the show.
    pub(super) fn open_scene(&mut self, clip: Id, inner: Option<Id>, cx: &mut Context<Self>) {
        let Some(c) = self.seq().and_then(|s| s.clip(clip)).filter(|c| c.is_scene()).cloned() else { return };
        self.scene_view.push((self.zoom, self.scroll_ms));
        let Some(inner_seq) = c.compound else { return };
        let (at, here) = (c.source_held(self.playhead), self.canvas);
        self.compound_trail.push(here);
        self.playhead = at;
        self.enter(inner_seq, cx);
        self.zoom_to_fit(cx);
        if inner.is_some() {
            self.pick_only(inner);
        }
        self.seek(at, cx);
    }

    /// Back out to the show, at the moment the scene was at, that scene picked.
    pub(super) fn leave_scene(&mut self, cx: &mut Context<Self>) {
        let at = self.outer_scene().map(|(_, c)| {
            let own = self.playhead.clamp(c.in_ms, c.out_ms.saturating_sub(1).max(c.in_ms));
            (c.id, c.start_ms + c.rel_of((own - c.in_ms) as f64).round() as u64)
        });
        if let Some((_, at)) = at {
            self.playhead = at;
        }
        if let Some(outer) = self.compound_trail.pop() {
            self.enter(outer, cx);
        }
        if let Some((zoom, scroll)) = self.scene_view.pop() {
            (self.zoom, self.scroll_ms) = (zoom, scroll);
        }
        if let Some((clip, at)) = at {
            self.pick_only(Some(clip));
            self.seek(at, cx);
        }
    }

    /// The clip on the timeline shown that `clip`, a picture in the player, belongs to: itself, or the
    /// scene it's in.
    pub(super) fn on_timeline(&self, clip: Id) -> Option<Id> {
        if self.seq()?.clip(clip).is_some() {
            return Some(clip);
        }
        self.project.as_ref()?.scene_of(self.canvas, clip).map(|c| c.id)
    }

    // ------------------------------------------------------------ on the timeline

    /// How many pictures `c`'s strip has room for on the timeline as it's zoomed (a power of two, so
    /// zooming asks for more now and then, not all along); one while it's out of sight.
    fn scene_room(&self, c: &Clip) -> u64 {
        let width = c.len_ms() as f32 / 1000.0 * self.pps();
        let left = self.x_of(c.start_ms);
        if left > self.shown_w() || left + width < 0.0 {
            return 1;
        }
        ((width / APART).ceil().max(1.0) as u64).next_power_of_two().min(ALONG)
    }

    /// The pictures every scene has room for now: the strips are asked for again when it changes.
    pub(super) fn scene_rooms(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for c in self.seq().into_iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips).filter(|c| c.is_scene()) {
            self.scene_room(c).hash(&mut h);
        }
        h.finish()
    }

    /// Pictures along each scene, as many as there's room for, drawn as the player draws them, one scene
    /// after the other on a thread of its own and never while something plays. (Every one means decoding
    /// all the scene's videos up to it: all of them for a long recording took minutes of the media engine.)
    pub(super) fn want_scene_strips(&mut self) {
        // what's still being made was for how it was: started again with what's wanted now
        let run = self.scene_strips_run.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        for k in std::mem::take(&mut self.scene_strips_asked) {
            if self.comp_strips.get(&k).is_some_and(|s| s.is_none()) {
                self.comp_strips.remove(&k);
            }
        }
        let Some(p) = &self.project else { return };
        let mut wanted: Vec<(u64, u64, Owned)> = Vec::new();
        let mut of: Vec<(Id, u64)> = Vec::new();
        let clips = self.seq().into_iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips).filter(|c| c.is_scene());
        for c in clips {
            let Some(k) = c.compound.and_then(|id| p.compound(id)) else { continue };
            let mut h = std::collections::hash_map::DefaultHasher::new();
            serde_json::to_string(&k.sequence).unwrap_or_default().hash(&mut h);
            for m in k.sequence.tracks.iter().flat_map(|t| &t.clips).filter_map(|c| p.media(c.media)) {
                serde_json::to_string(m).unwrap_or_default().hash(&mut h);
            }
            let length = k.sequence.duration_ms().max(1);
            let every = (length / self.scene_room(c)).max(length / ALONG).max(700);
            every.hash(&mut h);
            let key = h.finish();
            of.push((c.id, key));
            if !self.comp_strips.contains_key(&key) && !wanted.iter().any(|w| w.0 == key) {
                wanted.push((
                    key,
                    every,
                    Owned {
                        media: p.media.clone(),
                        seq: k.sequence.clone(),
                        compounds: p.compounds.clone(),
                        multicams: p.multicams.clone(),
                        variables: p.variables.clone(),
                        values: p.values.clone(),
                    },
                ));
            }
        }
        for (clip, key) in of {
            // (until the new ones are there, the ones it had)
            let there = |k: &u64| self.comp_strips.get(k).is_some_and(|s| s.is_some());
            if there(&key) || !self.scene_strip_of.get(&clip).is_some_and(there) {
                self.scene_strip_of.insert(clip, key);
            }
        }
        if wanted.is_empty() {
            return;
        }
        wanted.iter().for_each(|w| drop(self.comp_strips.insert(w.0, None)));
        self.scene_strips_asked = wanted.iter().map(|w| w.0).collect();
        let (tx, busy, runs) = (self.tx.clone(), self.strips_wait.clone(), self.scene_strips_run.clone());
        let given_up = move || runs.load(std::sync::atomic::Ordering::Relaxed) != run;
        let turn = self.scene_strips_turn.clone();
        let _ = std::thread::Builder::new().name("scene-strips".into()).spawn(move || {
            // (once zooming has settled, and after the one before has stopped)
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
            if given_up() {
                return;
            }
            for (key, every, o) in wanted {
                let length = o.seq.duration_ms().max(1);
                let (w, h) = (o.seq.size.0.max(1) as f32, o.seq.size.1.max(1) as f32);
                let wide = (STRIP_H as f32 * w / h).round().max(2.0) as u32;
                let mut images = Vec::new();
                if let Ok(mut r) = SequenceRenderer::new_with(o.view(), Some((wide, STRIP_H))) {
                    for t in (0..length).step_by(every as usize) {
                        while busy.load(std::sync::atomic::Ordering::Relaxed) && !given_up() {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                        if given_up() {
                            return;
                        }
                        let size = r.out_size();
                        let px = match r.shown(t) {
                            Shown::Pixels(px) => px,
                            #[allow(unreachable_patterns)]
                            _ => break,
                        };
                        let Some(image) = image::RgbaImage::from_raw(size.0, size.1, px) else { break };
                        images.push(Arc::new(RenderImage::new([image::Frame::new(image)])));
                    }
                }
                let strip = (!images.is_empty()).then(|| Arc::new(Strip { every_ms: every, aspect: w / h, images }));
                if tx.send(Done::CompStrip(key, strip)).is_err() {
                    return;
                }
            }
        });
    }

    // ------------------------------------------------------------ inside a scene

    /// How high that row is (0: not inside a scene).
    pub(super) fn scene_sound_h(&self) -> f32 {
        if self.outer_scene().is_some() { SOUND_H } else { 0.0 }
    }

    /// The recording's sound, as a row to look at under a scene's own tracks.
    pub(super) fn scene_sound(&self) -> Option<Div> {
        let (outer, scene) = self.outer_scene()?;
        let length = self.seq()?.duration_ms();
        let tracks = scene_clips::sound_under(outer, scene, length);
        let pps = self.pps();
        let waves: Vec<AnyElement> = tracks
            .iter()
            .filter(|t| !t.muted)
            .flat_map(|t| &t.clips)
            .filter(|c| !c.muted)
            .filter_map(|c| {
                let (left, width) = (self.x_of(c.start_ms), c.len_ms() as f32 / 1000.0 * pps);
                let wave = self.wave(c, self.medium(c.media), left, width, SOUND_H - 8.0)?;
                Some(div().absolute().top(px(4.)).left(px(left)).w(px(width)).h(px(SOUND_H - 8.0)).child(wave).into_any_element())
            })
            .collect();
        if waves.is_empty() {
            return None;
        }
        Some(
            div()
                .relative()
                .flex()
                .h(px(SOUND_H))
                .border_b_1()
                .border_color(tok::border())
                .child(
                    div()
                        .flex_none()
                        .w(px(HEADER_W))
                        .h_full()
                        .flex()
                        .items_center()
                        .pl(px(10.))
                        .border_r_1()
                        .border_color(tok::border())
                        .text_size(px(12.))
                        .text_color(tok::text_tertiary())
                        .child("Sound"),
                )
                .child(div().relative().flex_1().h_full().overflow_hidden().opacity(0.55).children(waves)),
        )
    }

    /// What's before and after an open scene's own stretch: dimmed, with the neighbours' names where
    /// there's room.
    pub(super) fn scene_ends(&self) -> Vec<AnyElement> {
        let Some((outer, scene)) = self.outer_scene() else { return Vec::new() };
        let clips = || outer.tracks.iter().flat_map(|t| &t.clips).filter(|c| c.is_scene());
        let before = clips().filter(|c| c.end_ms() <= scene.start_ms).max_by_key(|c| c.start_ms);
        let after = clips().filter(|c| c.start_ms >= scene.end_ms()).min_by_key(|c| c.start_ms);
        let named = |c: Option<&Clip>, wide: f32| {
            let c = c.filter(|_| wide >= 72.0)?;
            let name = self.project.as_ref()?.compound(c.compound?)?.name.clone();
            Some(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .max_w(px(wide.min(120.0) - 8.0))
                    .children(self.scene_glyph(c, 22.0))
                    .child(div().max_w_full().truncate().child(name)),
            )
        };
        let (from, to) = (self.x_of(scene.in_ms).max(0.0), self.x_of(scene.out_ms));
        let wide = self.timeline_bounds.borrow().map_or(1200.0, |b| f32::from(b.size.width) - HEADER_W);
        // (under the ruler and the lanes, which are the scene's own)
        let top = RULER_H + self.tray_h();
        let end = |left: f32, width: f32, inside: Option<Div>, left_edge: bool| {
            (width > 0.5).then(|| {
                div()
                    .absolute()
                    .top(px(top))
                    .bottom_0()
                    .left(px(HEADER_W + left))
                    .w(px(width))
                    .bg(tok::bg_app().opacity(0.72))
                    .border_color(tok::border())
                    .map(|d| if left_edge { d.border_r_1() } else { d.border_l_1() })
                    .overflow_hidden()
                    .flex()
                    .justify_center()
                    .pt(px(6.))
                    .text_size(px(11.))
                    .text_color(tok::text_secondary())
                    .children(inside)
                    .into_any_element()
            })
        };
        let after_w = (wide - to.max(0.0)).max(0.0);
        [
            end(0.0, from, named(before, from), true),
            // (its name near the scene's end, not in the middle of all that's empty)
            end(to.max(0.0), after_w, None, false),
            named(after, after_w).map(|n| {
                div()
                    .absolute()
                    .top(px(top + 6.0))
                    .left(px(HEADER_W + to.max(0.0) + 8.0))
                    .text_size(px(11.))
                    .text_color(tok::text_secondary())
                    .child(n)
                    .into_any_element()
            }),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}
