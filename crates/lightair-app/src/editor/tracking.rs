//! Motion tracking (docs/plans/editor-parity.md, D8): pick what to follow on the canvas (a box
//! put where it's clicked, or a mask's box), track it from the playhead to the clip's end on a
//! thread with its progress shown, then make one of the clip's masks, or another clip (a title,
//! a picture), follow it. How sure the tracker was is shown along the way, and where it lost
//! hold: an object without texture (a flat colour) can drift.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::{Clip, MediaKind, TrackKind};
use lightair_render::tracking::TrackPoint;

use super::looks::{label, with_hint};
use super::{Done, EditSession};
use crate::ui::tok;

/// Below this the tracker wasn't sure it still had hold.
const UNSURE: f32 = 0.6;
/// At or above this it was sure.
const SURE: f32 = 0.8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// The box is being put on what to follow.
    Picking,
    Running,
    Done,
}

/// A clip's motion being tracked.
pub(super) struct Tracking {
    pub(super) clip: Id,
    /// Centre and size, fractions of the picture.
    region: (f32, f32, f32, f32),
    /// The box's width as a share of the picture's (its height the same in pixels).
    size: f32,
    stage: Stage,
    pub(super) progress: f32,
    points: Vec<TrackPoint>,
    /// Points kept from earlier runs (the run going on replaces those in its stretch).
    kept: Vec<TrackPoint>,
    stop: Arc<AtomicBool>,
    dragging: bool,
}

fn colour_of(confidence: f32) -> u32 {
    if confidence >= SURE {
        0x4ADE80
    } else if confidence >= UNSURE {
        0xFBBF24
    } else {
        0xF87171
    }
}

impl EditSession {
    /// The picked clip, if it's a video that can be tracked.
    fn trackable(&self) -> Option<(Clip, f32)> {
        let c = self.selected.and_then(|id| self.seq()?.clip(id)).cloned()?;
        let m = self.medium(c.media)?;
        (m.kind == MediaKind::Video && c.angle.is_none() && c.compound.is_none() && !c.adjustment)
            .then(|| (c, m.width.max(1) as f32 / m.height.max(1) as f32))
    }

    /// Track Motion…: the picked video's tracking begins, a box in its middle to put on what to
    /// follow.
    pub(super) fn start_tracking(&mut self, cx: &mut Context<Self>) {
        let Some((c, aspect)) = self.trackable() else {
            self.note = Some("Pick a video clip to track something in it.".into());
            cx.notify();
            return;
        };
        if self.playing.is_some() {
            self.stop(cx);
        }
        // the playhead over the clip, where tracking starts
        if self.playhead < c.start_ms || self.playhead >= c.end_ms() {
            self.seek(c.start_ms, cx);
        }
        let size = 0.12;
        self.tracking = Some(Tracking {
            clip: c.id,
            region: (0.5, 0.5, size, size * aspect),
            size,
            stage: Stage::Picking,
            progress: 0.0,
            points: Vec::new(),
            kept: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            dragging: false,
        });
        cx.notify();
    }

    /// The box's size changed (its centre kept).
    fn track_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let aspect = self.trackable().map_or(16.0 / 9.0, |(_, a)| a);
        if let Some(t) = &mut self.tracking {
            t.size = size;
            t.region.2 = size;
            t.region.3 = (size * aspect).min(0.9);
        }
        cx.notify();
    }

    /// A click on the canvas while the box is being put: its centre there (and dragged on).
    pub(super) fn tracking_down(&mut self, p: (f32, f32), cx: &mut Context<Self>) -> bool {
        let Some(t) = &self.tracking else { return false };
        if t.stage != Stage::Picking {
            return false;
        }
        self.tracking_move_to(p, cx);
        if let Some(t) = &mut self.tracking {
            t.dragging = true;
        }
        true
    }

    pub(super) fn tracking_move(&mut self, p: (f32, f32), cx: &mut Context<Self>) -> bool {
        if !self.tracking.as_ref().is_some_and(|t| t.dragging) {
            return false;
        }
        self.tracking_move_to(p, cx);
        true
    }

    pub(super) fn tracking_up(&mut self) -> bool {
        match &mut self.tracking {
            Some(t) if t.dragging => {
                t.dragging = false;
                true
            }
            _ => false,
        }
    }

    fn tracking_move_to(&mut self, p: (f32, f32), cx: &mut Context<Self>) {
        let Some(clip) = self.tracking.as_ref().map(|t| t.clip) else { return };
        let Some(at) = self.placed.iter().rev().find(|q| q.clip == clip).copied() else { return };
        let fx = ((p.0 - (at.center.0 - at.size.0 / 2.0)) / at.size.0.max(1.0)).clamp(0.0, 1.0);
        let fy = ((p.1 - (at.center.1 - at.size.1 / 2.0)) / at.size.1.max(1.0)).clamp(0.0, 1.0);
        if let Some(t) = &mut self.tracking {
            t.region.0 = fx;
            t.region.1 = fy;
        }
        cx.notify();
    }

    /// Tracks the box from the playhead to the clip's end (or, `back`, to its start), a point a
    /// frame, on a thread; each point drawn as it's found.
    fn track_from_here(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(t) = &self.tracking else { return };
        let (clip, region) = (t.clip, t.region);
        let Some(c) = self.seq().and_then(|s| s.clip(clip)).cloned() else { return };
        let Some(mut m) = self.medium(c.media).cloned() else { return };
        let fps = self.seq().map_or(30.0, |s| s.fps).max(1.0);
        let from = c.source_held(self.playhead);
        let to = if back { c.in_ms } else { c.out_ms.saturating_sub(1) };
        if from.abs_diff(to) <= 50 {
            self.note = Some(
                if back {
                    "The playhead is at the clip's start: there's nothing before it to track."
                } else {
                    "The playhead is at the clip's end: move it to where tracking should start."
                }
                .into(),
            );
            cx.notify();
            return;
        }
        // a proxy reads quicker, and its picture is the same
        if let Some(p) = m.proxy() {
            m.path = p;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(t) = &mut self.tracking {
            t.stage = Stage::Running;
            t.progress = 0.0;
            t.stop = stop.clone();
            // what earlier runs found outside this stretch stays; this run is drawn as it comes
            let (lo, hi) = (from.min(to), from.max(to));
            let mut kept: Vec<TrackPoint> = std::mem::take(&mut t.points);
            kept.retain(|p| p.at_ms < lo || p.at_ms > hi);
            t.kept = kept;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = lightair_render::tracking::track_each(&m, region, (from, to), (1000.0 / fps) as u64, |p, f| {
                let _ = tx.send(Done::TrackPoint(*p, f));
                !stop.load(Ordering::Relaxed)
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(Done::Tracked(r));
        });
        cx.notify();
    }

    /// A point found while tracking: on the path at once.
    pub(super) fn take_track_point(&mut self, p: TrackPoint, fraction: f32, cx: &mut Context<Self>) {
        if let Some(t) = &mut self.tracking
            && t.stage == Stage::Running
        {
            t.points.push(p);
            t.progress = fraction;
            cx.notify();
        }
    }

    /// From the tracked spot at the playhead on (or back): the box put there, tracked again,
    /// what's tracked joined to what was.
    fn extend_from_here(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(t) = &self.tracking else { return };
        let src = self.seq().and_then(|s| s.clip(t.clip)).map(|c| c.source_held(self.playhead));
        let at = src.and_then(|s| t.points.iter().min_by_key(|p| p.at_ms.abs_diff(s)).copied());
        if let (Some(p), Some(t)) = (at, &mut self.tracking) {
            t.region.0 = p.x;
            t.region.1 = p.y;
        }
        self.track_from_here(back, cx);
    }

    /// For the Remote API: `clip`'s region (centre and size, picture fractions) tracked from the
    /// playhead.
    pub(super) fn api_track(
        &mut self,
        clip: Id,
        region: (f32, f32, f32, f32),
        back: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.tracking.as_ref().is_some_and(|t| t.stage == Stage::Running) {
            return Err("tracking is running: wait for it, or see editor.tracking.status".into());
        }
        self.pick_only(Some(clip));
        self.start_tracking(cx);
        let Some(t) = &mut self.tracking else { return Err("that clip isn't a video that can be tracked".into()) };
        t.region =
            (region.0.clamp(0.0, 1.0), region.1.clamp(0.0, 1.0), region.2.clamp(0.02, 0.9), region.3.clamp(0.02, 0.9));
        self.track_from_here(back, cx);
        match self.tracking.as_ref().map(|t| t.stage) {
            Some(Stage::Running) => Ok(()),
            _ => Err(self.note.clone().map_or("it couldn't start".into(), |n| n.to_string())),
        }
    }

    /// Where tracking stands, for the Remote API.
    pub(super) fn tracking_json(&self) -> serde_json::Value {
        let Some(t) = &self.tracking else { return serde_json::json!({"stage": "none"}) };
        let lost = t.points.iter().find(|p| p.confidence < UNSURE).map(|p| p.at_ms);
        serde_json::json!({
            "clip": t.clip,
            "stage": match t.stage { Stage::Picking => "picking", Stage::Running => "running", Stage::Done => "done" },
            "progress": t.progress,
            "points": t.points.len(),
            "least_sure": t.points.iter().map(|p| p.confidence).fold(1.0f32, f32::min),
            "lost_at_ms": lost,
        })
    }

    /// For the Remote API: the tracked spot followed by mask `mask` (from 1) of the tracked clip,
    /// or by clip `follower`.
    pub(super) fn api_follow(
        &mut self,
        mask: Option<usize>,
        follower: Option<Id>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let t = self.tracking.as_ref().filter(|t| t.stage == Stage::Done).ok_or("nothing has been tracked yet")?;
        let (clip, points) = (t.clip, t.points.clone());
        let mut ok = false;
        match (mask, follower) {
            (Some(n), _) => {
                let mid =
                    self.seq().and_then(|s| s.clip(clip)).and_then(|c| c.masks.get(n.saturating_sub(1))).map(|m| m.id);
                let mid = mid.ok_or_else(|| format!("the clip has no mask {n}"))?;
                self.change(
                    |s| {
                        if let Some(c) = s.clip_mut(clip) {
                            ok = c.mask_follow(mid, &points);
                        }
                    },
                    cx,
                );
            }
            (None, Some(f)) => self.change(|s| ok = s.follow(f, clip, &points), cx),
            (None, None) => return Err("`mask` or `follower` is needed".into()),
        }
        if ok { Ok(()) } else { Err("it isn't over the tracked part of the clip".into()) }
    }

    pub(super) fn take_tracked(&mut self, r: Result<Vec<TrackPoint>, String>, cx: &mut Context<Self>) {
        let Some(t) = &mut self.tracking else { return };
        match r {
            Ok(points) if points.len() > 1 => {
                // joined to what earlier runs kept, in order of time
                let mut all = std::mem::take(&mut t.kept);
                all.extend(points);
                all.sort_by_key(|p| p.at_ms);
                all.dedup_by_key(|p| p.at_ms);
                t.points = all;
                t.stage = Stage::Done;
            }
            Ok(_) => {
                t.stage = Stage::Picking;
                self.note = Some("Nothing was tracked: try a box with more detail in it.".into());
            }
            Err(e) => {
                t.stage = Stage::Picking;
                self.note = Some(format!("Tracking failed: {e}").into());
            }
        }
        cx.notify();
    }

    /// Where tracking stands, in the inspector: putting the box, tracking, or what to attach.
    pub(super) fn tracking_card(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.tracking.as_ref().filter(|t| t.clip == c.id)?;
        let close =
            Button::new("ed-track-close").label("Done").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| {
                if let Some(t) = this.tracking.take() {
                    t.stop.store(true, Ordering::Relaxed);
                }
                cx.notify();
            }));
        let title = label("TRACK MOTION").when(matches!(t.stage, Stage::Picking), |d| {
            with_hint(d, "Drag the box to move it. Something with detail in it holds best; a flat colour can drift. Tracks from the playhead to the clip's start or end, a point a frame.")
        });
        let body = body.child(div().flex().items_end().child(title.flex_1()).child(close));
        Some(match t.stage {
            Stage::Picking => {
                let mut masks = div().flex().flex_wrap().gap_1();
                for (n, m) in c.masks.iter().enumerate() {
                    let r = (m.x, m.y, m.w.abs().min(0.4), m.h.abs().min(0.4));
                    masks = masks.child(
                        Button::new(("ed-track-mask", n)).label(format!("Mask {}", n + 1)).xsmall().outline().on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(t) = &mut this.tracking {
                                    t.region = r;
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                let sizes: [(&'static str, u32); 3] = [("Small", 7), ("Medium", 12), ("Large", 20)];
                body.child(
                    div()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child("Click what to follow on the canvas."),
                )
                .child(label("BOX"))
                .child(self.chips(
                    "ed-track-size",
                    &sizes,
                    (t.size * 100.0).round() as u32,
                    |this, v, cx| this.track_size(v as f32 / 100.0, cx),
                    cx,
                ))
                .when(!c.masks.is_empty(), |d| d.child(label("OR A MASK'S BOX")).child(masks))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("ed-track-back")
                                .label("Track back")
                                .icon(crate::ui::icon("chevrons-left"))
                                .small()
                                .outline()
                                .on_click(cx.listener(|this, _, _, cx| this.track_from_here(true, cx))),
                        )
                        .child(
                            Button::new("ed-track-go")
                                .label("Track forward")
                                .icon(crate::ui::icon("chevrons-right"))
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.track_from_here(false, cx))),
                        ),
                )
            }
            Stage::Running => body
                .child(div().text_size(px(12.)).child(format!("Tracking… {:.0}%", t.progress * 100.0)))
                .child(div().h(px(6.)).w_full().rounded_full().bg(tok::bg_app()).child(
                    div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(t.progress.clamp(0.0, 1.0))),
                ))
                .child(Button::new("ed-track-stop").label("Stop").xsmall().outline().on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(t) = &this.tracking {
                            t.stop.store(true, Ordering::Relaxed);
                        }
                        cx.notify();
                    },
                ))),
            Stage::Done => self.tracked_card(c, t, body, cx),
        })
    }

    /// Tracked: how sure it was along the clip, and what can follow it.
    fn tracked_card(&self, c: &Clip, t: &Tracking, body: Div, cx: &mut Context<Self>) -> Div {
        let pts = &t.points;
        let span = pts.last().map_or(0, |p| p.at_ms).saturating_sub(pts.first().map_or(0, |p| p.at_ms));
        let lost = pts.iter().find(|p| p.confidence < UNSURE);
        // how sure, along it: the least sure in each stretch
        let bins = 48.min(pts.len()).max(1);
        let mut strip = div().flex().h(px(8.)).w_full().rounded(px(2.)).overflow_hidden();
        for b in 0..bins {
            let (a, z) = (b * pts.len() / bins, ((b + 1) * pts.len() / bins).max(b * pts.len() / bins + 1));
            let least = pts[a..z.min(pts.len())].iter().map(|p| p.confidence).fold(1.0f32, f32::min);
            strip = strip.child(div().flex_1().h_full().bg(rgb(colour_of(least))));
        }
        let summary = match lost {
            None => format!("Followed for {:.1} s, sure all the way.", span as f32 / 1000.0),
            Some(p) => format!(
                "Lost hold at {} ({:.0}% sure).",
                super::short(c.rel_of(p.at_ms.saturating_sub(c.in_ms) as f64).round() as u64),
                (p.confidence * 100.0).floor()
            ),
        };
        let cid = c.id;
        // the points tracked, taken when a button is clicked (not copied for each as it's drawn)
        let tracked = move |this: &Self| this.tracking.as_ref().filter(|t| t.clip == cid).map(|t| t.points.clone());
        let mut follow = div().flex().flex_col().gap_1();
        for (n, m) in c.masks.iter().enumerate() {
            let mid = m.id;
            follow = follow.child(
                Button::new(("ed-follow-mask", n))
                    .label(format!("Mask {} follows it", n + 1))
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(points) = tracked(this) else { return };
                        this.change(
                            |s| {
                                if let Some(c) = s.clip_mut(cid) {
                                    c.mask_follow(mid, &points);
                                }
                            },
                            cx,
                        );
                        this.note = Some("The mask follows the tracked spot (keys on its place).".into());
                    })),
            );
        }
        // the clips over it (titles, pictures) that can follow it
        if let Some(seq) = self.view()
            && let Some((ti, _)) = seq.find(cid)
        {
            let over: Vec<(Id, String)> = seq
                .tracks
                .iter()
                .enumerate()
                .filter(|(i, tr)| *i < ti && tr.kind == TrackKind::Video && !tr.captions)
                .flat_map(|(_, tr)| tr.clips.iter())
                .filter(|o| !o.adjustment && o.start_ms < c.end_ms() && c.start_ms < o.end_ms())
                .map(|o| (o.id, super::docked::clip_name(&seq, o)))
                .collect();
            for (n, (oid, name)) in over.into_iter().enumerate() {
                follow = follow.child(
                    Button::new(("ed-follow-clip", n))
                        .label(format!("“{name}” follows it"))
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(points) = tracked(this) else { return };
                            let mut ok = false;
                            this.change(|s| ok = s.follow(oid, cid, &points), cx);
                            this.note = Some(if ok {
                                "It follows the tracked spot (keys on its position).".into()
                            } else {
                                "It couldn't follow: it isn't over the tracked part of the clip.".into()
                            });
                            cx.notify();
                        })),
                );
            }
        }
        body.child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(summary))
            .child(strip)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(px(10.5))
                    .text_color(tok::text_tertiary())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().size(px(7.)).rounded_full().bg(rgb(colour_of(1.0))))
                            .child("sure"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().size(px(7.)).rounded_full().bg(rgb(colour_of(0.7))))
                            .child("unsure"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().size(px(7.)).rounded_full().bg(rgb(colour_of(0.0))))
                            .child("lost"),
                    )
                    .when(lost.is_some(), |d| {
                        d.child(crate::ui::info("ed-track-lost", "Where it lost hold, the path turns red. Track again with the box on more detail, or from just after it."))
                    }),
            )
            .child(label("MAKE IT FOLLOW").when(c.masks.is_empty(), |d| with_hint(d, "Add a mask in the Compose tab, or put a title over the clip, to make it follow.")))
            .child(follow)
            // more of it, from the spot at the playhead
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("ed-track-more-back")
                            .label("Back from here")
                            .icon(crate::ui::icon("chevrons-left"))
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.extend_from_here(true, cx))),
                    )
                    .child(
                        Button::new("ed-track-more-on")
                            .label("On from here")
                            .icon(crate::ui::icon("chevrons-right"))
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.extend_from_here(false, cx))),
                    ),
            )
            .child(
                Button::new("ed-track-again")
                    .label("Track again")
                    .icon(crate::ui::icon("rotate-ccw"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(t) = &mut this.tracking {
                            t.stage = Stage::Picking;
                            t.points.clear();
                            t.kept.clear();
                        }
                        cx.notify();
                    })),
            )
    }

    /// Over the canvas: the box being put, or the tracked path (coloured by how sure it was)
    /// with the spot at the playhead.
    pub(super) fn tracking_overlay(&self, to_px: &dyn Fn(f32, f32) -> (f32, f32), k: f32) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(t) = &self.tracking else { return out };
        let Some(at) = self.placed.iter().rev().find(|q| q.clip == t.clip).copied() else { return out };
        let origin = (at.center.0 - at.size.0 / 2.0, at.center.1 - at.size.1 / 2.0);
        let to = |fx: f32, fy: f32| to_px(origin.0 + fx * at.size.0, origin.1 + fy * at.size.1);
        let boxed = |r: (f32, f32, f32, f32), colour: u32| {
            let (x, y) = to(r.0 - r.2 / 2.0, r.1 - r.3 / 2.0);
            let (w, h) = (r.2 * at.size.0 * k, r.3 * at.size.1 * k);
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .border_2()
                .border_color(rgb(colour))
                .child(div().absolute().left(px(w / 2.0 - 5.0)).top(px(h / 2.0)).w(px(10.)).h(px(1.)).bg(rgb(colour)))
                .child(div().absolute().left(px(w / 2.0)).top(px(h / 2.0 - 5.0)).w(px(1.)).h(px(10.)).bg(rgb(colour)))
                .into_any_element()
        };
        match t.stage {
            Stage::Picking => out.push(boxed(t.region, 0xFACC15)),
            // tracking, nothing back yet: where it began
            Stage::Running if t.points.is_empty() => out.push(boxed(t.region, 0xFACC15)),
            Stage::Running | Stage::Done => {
                // (while tracking: what earlier runs kept, and this run's path as it grows)
                let line = |v: &[TrackPoint]| -> Vec<((f32, f32), u32)> {
                    v.iter().map(|p| (to(p.x, p.y), colour_of(p.confidence))).collect()
                };
                let lines = [line(&t.kept), line(&t.points)];
                out.push(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| {
                            for w in lines.iter().flat_map(|l| l.windows(2)) {
                                let mut p = gpui_kit::PathBuilder::stroke(px(2.));
                                p.move_to(point(b.origin.x + px(w[0].0.0), b.origin.y + px(w[0].0.1)));
                                p.line_to(point(b.origin.x + px(w[1].0.0), b.origin.y + px(w[1].0.1)));
                                if let Ok(path) = p.build() {
                                    window.paint_path(path, rgb(w[1].1));
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .into_any_element(),
                );
                // the spot at the playhead
                let c = self.seq().and_then(|s| s.clip(t.clip));
                if let Some(src) = c.map(|c| c.source_held(self.playhead))
                    && let Some(p) = t.points.iter().min_by_key(|p| p.at_ms.abs_diff(src))
                {
                    out.push(boxed((p.x, p.y, t.region.2, t.region.3), colour_of(p.confidence)));
                }
            }
        }
        out
    }
}
