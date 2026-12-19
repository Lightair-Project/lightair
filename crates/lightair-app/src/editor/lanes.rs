//! Inner timeline lanes (docs/plans/editor-compositions-design.md, screen 5): a composition clip
//! opened on the timeline shows its timed elements (`data-track-index`) as thin lanes under it,
//! drawn only inside the clip's span. Dragging one moves it, dragging an edge trims it; letting
//! go writes its `data-start`/`data-duration` into the page (`move_element`: only those
//! attributes change) and the composition is read again.

use lightair_compose::composition as comp;
use lightair_render::sequence::{Clip, Track};

use super::*;

/// One lane's height, the inner clips' height, and the room under the last lane.
const LANE_H: f32 = 18.0;
const INNER_H: f32 = 14.0;
const LANES_FOOT: f32 = 4.0;
/// The inner clips' colours: picture, sound.
const INNER: u32 = 0x7FA33A;
const INNER_SOUND: u32 = 0x3B6A9E;
/// The composition clips' own colour (its wash under the lanes).
pub(super) const OLIVE: u32 = 0x4D7C0F;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum InnerPart {
    Body,
    Start,
    End,
}

/// An inner clip being dragged: whose (clip, medium, element), which part, where it was taken
/// (composition seconds) and where it is now.
#[derive(Clone, Debug)]
pub(super) struct InnerDrag {
    clip: Id,
    media: Id,
    elem: String,
    part: InnerPart,
    grab_s: f64,
    from: (f64, f64),
    pub now: (f64, f64),
    /// The pointer's window x (the readout follows it).
    x: f32,
}

impl EditSession {
    /// The lanes' height the track wants now: the most any of its opened composition clips has.
    fn lanes_target(&self, t: &Track) -> f32 {
        let media: &[Media] = self.project.as_ref().map_or(&[], |p| &p.media);
        t.clips
            .iter()
            .filter(|c| self.comp.expanded.contains(&c.id))
            .filter_map(|c| {
                let m =
                    lightair_render::sequence::media_of(media, c.media).filter(|m| m.kind == MediaKind::Composition)?;
                let n = self.lane_indexes(m.id).len();
                (n > 0).then_some(n as f32 * LANE_H + LANES_FOOT)
            })
            .fold(0.0, f32::max)
    }

    /// The track's lanes' height as drawn (easing toward what it wants).
    pub(super) fn lanes_extra(&self, t: &Track) -> f32 {
        let target = self.lanes_target(t);
        let mut map = self.comp.lanes_h.borrow_mut();
        if target == 0.0 && map.get(&t.id).is_none() {
            return 0.0;
        }
        map.toward(t.id, target, std::time::Instant::now())
    }

    /// Some track's lanes are still opening or closing (the timeline draws again).
    pub(super) fn lanes_moving(&self) -> bool {
        self.comp.lanes_h.borrow().moving(std::time::Instant::now())
    }

    /// The `data-track-index` values a composition's elements use, in order.
    fn lane_indexes(&self, media: Id) -> Vec<i32> {
        let Some(f) = self.comp.facts.get(&media) else { return Vec::new() };
        let mut v: Vec<i32> = f.elements.iter().map(|e| e.track).collect();
        v.sort();
        v.dedup();
        v
    }

    /// The track header's lane labels under its name: each lane's element ids (or a sound's file
    /// name), indented.
    pub(super) fn lane_labels(&self, track: &Track, base_h: f32, h: f32) -> Option<AnyElement> {
        if h - base_h < 0.5 {
            return None;
        }
        let media: &[Media] = self.project.as_ref().map_or(&[], |p| &p.media);
        let c = track.clips.iter().find(|c| {
            self.comp.expanded.contains(&c.id)
                && lightair_render::sequence::media_of(media, c.media).is_some_and(|m| m.kind == MediaKind::Composition)
        })?;
        let facts = self.comp.facts.get(&c.media)?;
        let mut col = div().absolute().left_0().top(px(base_h)).w(px(HEADER_W)).flex().flex_col();
        for lane in self.lane_indexes(c.media) {
            let names: Vec<String> = facts
                .elements
                .iter()
                .filter(|e| e.track == lane)
                .map(|e| match (e.kind, e.id.is_empty()) {
                    (comp::ElementKind::Audio, _) => {
                        e.src.as_deref().and_then(|s| s.rsplit('/').next()).unwrap_or("sound").to_string()
                    }
                    (_, true) => e.tag.clone(),
                    _ => format!("#{}", e.id),
                })
                .collect();
            col = col.child(
                div()
                    .h(px(LANE_H))
                    .pl(px(30.))
                    .pr_2()
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .font_family(ui::MONO)
                    .text_color(tok::text_tertiary())
                    .child(div().min_w_0().truncate().child(names.join("  "))),
            );
        }
        Some(col.into_any_element())
    }

    /// The inner clips of the track's opened composition clips, for its lane (inside each clip's
    /// span, on a wash of the composition's colour).
    pub(super) fn inner_lanes(
        &self,
        ti: usize,
        track: &Track,
        base_h: f32,
        h: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if h - base_h < 0.5 {
            return out;
        }
        let pps = self.pps();
        let media: &[Media] = self.project.as_ref().map_or(&[], |p| &p.media);
        for c in track.clips.iter().filter(|c| self.comp.expanded.contains(&c.id)) {
            let Some(m) =
                lightair_render::sequence::media_of(media, c.media).filter(|m| m.kind == MediaKind::Composition)
            else {
                continue;
            };
            let Some(facts) = self.comp.facts.get(&m.id) else { continue };
            let lanes = self.lane_indexes(m.id);
            let left = self.x_of(c.start_ms);
            let width = c.len_ms() as f32 / 1000.0 * pps;
            // the wash, under the clip's span only
            out.push(
                div()
                    .absolute()
                    .top(px(base_h))
                    .left(px(left))
                    .w(px(width))
                    .h(px(h - base_h))
                    .bg(rgb(OLIVE).opacity(0.10))
                    .into_any_element(),
            );
            let mut span = div()
                .absolute()
                .top(px(base_h))
                .left(px(left))
                .w(px(width))
                .h(px(lanes.len() as f32 * LANE_H))
                .overflow_hidden();
            for e in &facts.elements {
                let Some(lane) = lanes.iter().position(|l| *l == e.track) else { continue };
                let key = (m.id, e.id.clone());
                let dragged = self.comp.inner.as_ref().filter(|d| d.clip == c.id && d.elem == e.id).map(|d| d.now);
                let (start, dur) =
                    dragged.or_else(|| self.comp.inner_held.get(&key).copied()).unwrap_or((e.start_s, e.duration_s));
                let x0 = self.comp_x(c, start) - left;
                let x1 = self.comp_x(c, start + dur) - left;
                if x1 < 0.0 || x0 > width {
                    continue;
                }
                let picked = self.comp.inner_picked.as_ref().is_some_and(|p| p.0 == c.id && p.1 == e.id);
                let trimming = dragged.is_some() && self.comp.inner.as_ref().is_some_and(|d| d.part != InnerPart::Body);
                let sound = e.kind == comp::ElementKind::Audio;
                let name = if e.id.is_empty() { e.tag.clone() } else { e.id.clone() };
                let (cid, mid, eid) = (c.id, m.id, e.id.clone());
                let locked = track.locked;
                let w = (x1 - x0).max(3.0);
                span = span.child(
                    div()
                        .id(SharedString::from(format!("inner-{cid}-{}-{}", e.id, e.line)))
                        .absolute()
                        .left(px(x0))
                        .top(px(lane as f32 * LANE_H + 2.0))
                        .w(px(w))
                        .h(px(INNER_H))
                        .rounded(px(3.))
                        .bg(rgb(if sound { INNER_SOUND } else { INNER }))
                        .border_color(if picked { rgb(0xFFFFFF).into() } else { hsla(0., 0., 0., 0.35) })
                        .map(|d| if picked { d.border_2() } else { d.border_1() })
                        .overflow_hidden()
                        .px_1()
                        .flex()
                        .items_center()
                        .text_size(px(9.5))
                        .font_family(ui::MONO)
                        .text_color(rgba(0xFFFFFFEB))
                        .whitespace_nowrap()
                        .child(name)
                        .when(!locked && self.tool == tools::Tool::Select, |d| d.cursor(CursorStyle::ResizeLeftRight))
                        .when(picked && trimming, |d| {
                            let end = self.comp.inner.as_ref().is_some_and(|d| d.part == InnerPart::End);
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(-2.))
                                    .when(end, |d| d.right(px(-1.)))
                                    .when(!end, |d| d.left(px(-1.)))
                                    .w(px(6.))
                                    .h(px(16.))
                                    .rounded(px(2.))
                                    .bg(rgb(0xFFFFFF)),
                            )
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.comp.inner_picked = Some((cid, eid.clone()));
                                if locked || this.tool != tools::Tool::Select {
                                    cx.notify();
                                    return;
                                }
                                let Some(c) = this.seq().and_then(|s| s.clip(cid)).cloned() else { return };
                                let Some(t) = this.time_at(ev.position.x) else { return };
                                let at = comp_time(&c, t);
                                // an edge (6 px of it) trims; the rest moves
                                let x = ev.position.x;
                                let (sx, ex) = (this.window_x_of(&c, start), this.window_x_of(&c, start + dur));
                                let part = if (f32::from(x) - sx).abs() < 6.0 {
                                    InnerPart::Start
                                } else if (ex - f32::from(x)).abs() < 6.0 {
                                    InnerPart::End
                                } else {
                                    InnerPart::Body
                                };
                                this.comp.inner = Some(InnerDrag {
                                    clip: cid,
                                    media: mid,
                                    elem: eid.clone(),
                                    part,
                                    grab_s: at,
                                    from: (start, dur),
                                    now: (start, dur),
                                    x: f32::from(x),
                                });
                                cx.notify();
                            }),
                        ),
                );
            }
            out.push(span.into_any_element());
            // the readout follows the pointer while dragging
            if let Some(d) = self.comp.inner.as_ref().filter(|d| d.clip == c.id) {
                let x = self.timeline_bounds.borrow().map_or(0.0, |b| d.x - f32::from(b.origin.x) - HEADER_W);
                out.push(
                    div()
                        .absolute()
                        .top(px(base_h - 26.0))
                        .left(px(x + 10.0))
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(px(6.))
                        .bg(tok::bg_raised())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_md()
                        .text_size(px(11.))
                        .text_color(tok::text())
                        .whitespace_nowrap()
                        .child(div().font_family(ui::MONO).child(d.elem.clone()))
                        .child(format!("· {:.2} → {:.2} s", d.now.0, d.now.0 + d.now.1))
                        .into_any_element(),
                );
            }
        }
        let _ = ti;
        out
    }

    /// A composition time of clip `c` (seconds from the composition's start) as an x in the
    /// lanes (from the timeline's left edge, scrolled).
    fn comp_x(&self, c: &Clip, s: f64) -> f32 {
        let t = c.start_ms as f64 + (s * 1000.0 - c.in_ms as f64) / c.speed.max(0.05) as f64;
        self.x_of(t.max(0.0) as u64) + if t < 0.0 { (t as f32) / 1000.0 * self.pps() } else { 0.0 }
    }

    /// The same as a window x.
    fn window_x_of(&self, c: &Clip, s: f64) -> f32 {
        let b = self.timeline_bounds.borrow().map_or(0.0, |b| f32::from(b.origin.x));
        b + HEADER_W + self.comp_x(c, s)
    }

    /// Follows an inner clip's drag: moved or trimmed, snapped to the playhead, the markers and
    /// the other inner clips' edges (8 px), and kept inside its clip's span.
    pub(super) fn inner_drag_to(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(mut d) = self.comp.inner.clone() else { return };
        let Some(c) = self.seq().and_then(|s| s.clip(d.clip)).cloned() else { return };
        let Some(t) = self.time_at(pos.x) else { return };
        let speed = c.speed.max(0.05) as f64;
        let at = comp_time(&c, t);
        // the clip's span, in the composition's time
        let lo = c.in_ms as f64 / 1000.0;
        let hi = lo + c.len_ms() as f64 / 1000.0 * speed;
        // snap points: the playhead, markers, other elements' edges
        let mut points: Vec<f64> = vec![comp_time(&c, self.playhead)];
        if let Some(seq) = self.seq() {
            points.extend(seq.markers.iter().map(|m| comp_time(&c, m.at_ms)));
        }
        if let Some(f) = self.comp.facts.get(&d.media) {
            for e in f.elements.iter().filter(|e| e.id != d.elem) {
                points.push(e.start_s);
                points.push(e.start_s + e.duration_s);
            }
        }
        let reach = 8.0 / self.pps() as f64 * speed;
        let snap = |v: f64| -> f64 {
            if !self.snapping {
                return v;
            }
            points
                .iter()
                .copied()
                .map(|p| (p, (p - v).abs()))
                .filter(|(_, dd)| *dd < reach)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(v, |(p, _)| p)
        };
        let (s0, d0) = d.from;
        let min_len = 1.0 / 30.0;
        d.now = match d.part {
            InnerPart::Body => {
                let mut s = s0 + (at - d.grab_s);
                // its start or its end snaps
                let by_start = snap(s);
                let by_end = snap(s + d0) - d0;
                s = if (by_start - s).abs() > 1e-9 { by_start } else { by_end };
                (s.clamp(lo, (hi - d0).max(lo)), d0)
            }
            InnerPart::Start => {
                let end = s0 + d0;
                let s = snap(at).clamp(lo, end - min_len);
                (s, end - s)
            }
            InnerPart::End => {
                let e = snap(at).clamp(s0 + min_len, hi);
                (s0, e - s0)
            }
        };
        d.now = ((d.now.0 * 1000.0).round() / 1000.0, (d.now.1 * 1000.0).round() / 1000.0);
        d.x = f32::from(pos.x);
        self.comp.inner = Some(d);
        cx.notify();
    }

    /// The drag let go: the page rewritten (only that element's `data-start`/`data-duration`),
    /// and read again; it stays where it was dropped meanwhile.
    pub(super) fn inner_drag_end(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(d) = self.comp.inner.take() else { return false };
        cx.notify();
        if d.now == d.from {
            return true;
        }
        if self.read_only() {
            self.refuse_read_only(cx);
            return true;
        }
        let Some(m) = self.medium(d.media).cloned() else { return true };
        let index = super::comp_ui::index_of(&m);
        let start = (d.part != InnerPart::End).then_some(d.now.0);
        let dur = (d.part != InnerPart::Body).then_some(d.now.1);
        let written = std::fs::read_to_string(&index).map_err(|e| e.to_string()).and_then(|before| {
            let after = comp::move_element(&before, &d.elem, start, dur).map_err(|e| e.to_string())?;
            std::fs::write(&index, &after).map_err(|e| e.to_string())?;
            Ok((before, after))
        });
        match written {
            Ok((before, after)) => {
                self.comp.inner_held.insert((d.media, d.elem.clone()), d.now);
                let name = if d.part == InnerPart::Body {
                    format!("Moved #{}", d.elem)
                } else {
                    format!("Trimmed #{}", d.elem)
                };
                // one undo step: the page's text before and after, and its medium read again
                let edit = super::FileEdit { path: index, before, after, name };
                if let Err(e) = self.file_edited(d.media, edit, cx) {
                    self.note = Some(format!("The composition couldn’t be read: {e}").into());
                }
                self.want_comp_facts();
            }
            Err(e) => self.note = Some(format!("#{} couldn’t be moved: {e}", d.elem).into()),
        }
        true
    }
}

/// Timeline time `t` (ms) as clip `c`'s composition time (seconds).
fn comp_time(c: &Clip, t: u64) -> f64 {
    ((t as f64 - c.start_ms as f64) * c.speed.max(0.05) as f64 + c.in_ms as f64) / 1000.0
}
