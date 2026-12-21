//! Picking clips on the timeline: a click picks one, ⌘-click adds or takes one away, ⇧-click
//! picks the range from the last one picked, and a box dragged over the tracks (a marquee)
//! picks what it touches (adding with ⌘ or ⇧). What's picked moves and is deleted together.

use super::*;

/// The box being dragged: where it began on the timeline (a time, and a height down the
/// tracks from the first one's top, unscrolled) so it stays put while the view scrolls; where
/// the pointer is now (a window point); what was picked before it (kept when adding); and
/// whether the view is scrolling under it (the pointer at an edge).
#[derive(Clone)]
pub(super) struct Marquee {
    from_ms: f32,
    from_y: f32,
    to: Point<Pixels>,
    base: Vec<Id>,
    scrolling: bool,
}

/// How close to the tracks' edge the pointer starts scrolling them (px), and how fast they go
/// at most (px a second, with the pointer well past the edge).
const EDGE_ZONE: f32 = 20.0;
const EDGE_MAX: f32 = 1800.0;

/// How fast the view scrolls with the pointer at `p` between `lo` and `hi` (px a second, less
/// than nothing toward `lo`): faster the further into the edge, and past it.
fn edge_speed(p: f32, lo: f32, hi: f32) -> f32 {
    let into = |d: f32| ((d / EDGE_ZONE).powi(2) * 200.0 + d * 6.0).min(EDGE_MAX);
    if p < lo + EDGE_ZONE {
        -into(lo + EDGE_ZONE - p)
    } else if p > hi - EDGE_ZONE {
        into(p - (hi - EDGE_ZONE))
    } else {
        0.0
    }
}

impl EditSession {
    /// What's picked: the clips, the inspector's one last.
    pub(super) fn is_picked(&self, clip: Id) -> bool {
        self.selected == Some(clip) || self.picked.contains(&clip)
    }

    /// Picks only `clip` (or nothing).
    pub(super) fn pick_only(&mut self, clip: Option<Id>) {
        if clip.is_some() {
            self.zoom_sel = None;
            self.layout_sel = None;
        }
        // a clip picked, or nothing: no transition stays picked; a clip: the tracks go back
        self.picked_transition = None;
        if clip.is_some() {
            self.picked_tracks.clear();
        }
        self.picked = clip.into_iter().collect();
        self.selected = clip;
    }

    /// A click on a clip with ⌘ (add or studio_take away) or ⇧ (the range from the last picked).
    pub(super) fn pick_click(&mut self, clip: Id, range: bool, cx: &mut Context<Self>) {
        self.picked_tracks.clear();
        self.zoom_sel = None;
        self.layout_sel = None;
        let Some(seq) = self.seq().cloned() else { return };
        match (range, self.selected) {
            (true, Some(anchor)) if anchor != clip => {
                let (Some((ta, _)), Some((tb, _))) = (seq.find(anchor), seq.find(clip)) else { return };
                let (a, b) = (seq.clip(anchor).cloned(), seq.clip(clip).cloned());
                let (Some(a), Some(b)) = (a, b) else { return };
                let (from, to) = (a.start_ms.min(b.start_ms), a.end_ms().max(b.end_ms()));
                let rows = ta.min(tb)..=ta.max(tb);
                let mut picked = self.picked.clone();
                for (ti, track) in seq.tracks.iter().enumerate().filter(|(i, _)| rows.contains(i)) {
                    for c in track.clips.iter().filter(|c| c.start_ms < to && c.end_ms() > from) {
                        if !picked.contains(&c.id) {
                            picked.push(c.id);
                        }
                    }
                    let _ = ti;
                }
                self.picked = picked;
                self.selected = Some(clip);
            }
            _ => {
                let mut picked = self.picked_clips();
                match picked.iter().position(|c| *c == clip) {
                    Some(i) => {
                        picked.remove(i);
                        self.selected = picked.last().copied();
                    }
                    None => {
                        picked.push(clip);
                        self.selected = Some(clip);
                    }
                }
                self.picked = picked;
            }
        }
        cx.notify();
    }

    /// A press on `clip` that may drag it: what's picked. A clip of several picked keeps them;
    /// with linkage, its linked clips come along. `alone` (⌥), or linkage off: only it, when
    /// what's picked is just it and its linked clips.
    pub(super) fn pick_for_drag(&mut self, clip: Id, alone: bool) {
        let group = self.seq().map(|s| s.linked(clip)).unwrap_or_else(|| vec![clip]);
        let mut now = self.picked_clips();
        now.sort();
        let mut its = group.clone();
        its.sort();
        let just_its_link = now == its;
        self.zoom_sel = None;
        self.layout_sel = None;
        self.picked_transition = None;
        self.picked_tracks.clear();
        // (with linkage, a clip picked on its own gets its linked clips back before it moves)
        let lone = now == [clip] && group.len() > 1;
        if alone || !self.is_picked(clip) || (!self.linkage && just_its_link) || (self.linkage && lone) {
            self.picked = if self.linkage && !alone { group } else { vec![clip] };
        }
        self.selected = Some(clip);
    }

    /// Linkage switched: off, what's picked is only the clip whose linked clips came with it.
    pub(super) fn set_linkage(&mut self, on: bool, cx: &mut Context<Self>) {
        self.linkage = on;
        if let Some(sel) = self.selected
            && !on
        {
            let mut its = self.seq().map(|s| s.linked(sel)).unwrap_or_default();
            its.sort();
            let mut now = self.picked_clips();
            now.sort();
            if now == its {
                self.pick_only(Some(sel));
            }
        }
        cx.notify();
    }

    /// Every clip, picked (⌘A).
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let all: Vec<Id> = self
            .seq()
            .map(|s| s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id)).collect())
            .unwrap_or_default();
        self.selected = all.last().copied();
        self.picked = all;
        cx.notify();
    }

    pub(super) fn begin_marquee(&mut self, at: Point<Pixels>, adding: bool) {
        self.zoom_sel = None;
        self.layout_sel = None;
        let base = if adding { self.picked_clips() } else { Vec::new() };
        if !adding {
            self.pick_only(None);
        }
        let Some(b) = *self.timeline_bounds.borrow() else { return };
        let from_ms = (f32::from(at.x - b.origin.x) - HEADER_W).max(0.0) / self.pps() * 1000.0 + self.scroll_ms;
        let from_y = f32::from(at.y - b.origin.y) - self.rows_top();
        self.marquee = Some(Marquee { from_ms, from_y, to: at, base, scrolling: false });
    }

    /// Where the tracks show, in window points: (left, top, right, bottom).
    pub(super) fn lanes_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let b = (*self.timeline_bounds.borrow())?;
        let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
        Some((x + HEADER_W, y + self.tracks_top(), x + f32::from(b.size.width), y + f32::from(b.size.height)))
    }

    /// Where the box began, in window points (out of view when that's scrolled away).
    fn marquee_from(&self) -> Option<(f32, f32)> {
        let m = self.marquee.as_ref()?;
        let b = (*self.timeline_bounds.borrow())?;
        let x = f32::from(b.origin.x) + HEADER_W + (m.from_ms - self.scroll_ms) / 1000.0 * self.pps();
        Some((x, f32::from(b.origin.y) + self.rows_top() + m.from_y))
    }

    /// The box as it stands, in window points (x0, y0, x1, y1): from where it began on the
    /// timeline to the pointer, held inside the tracks. The part scrolled out of view still
    /// picks.
    fn marquee_box(&self) -> Option<(f32, f32, f32, f32)> {
        let m = self.marquee.as_ref()?;
        let (l, t, r, b) = self.lanes_rect()?;
        let (fx, fy) = self.marquee_from()?;
        let (tx, ty) = (f32::from(m.to.x).clamp(l, r), f32::from(m.to.y).clamp(t, b));
        Some((fx.min(tx), fy.min(ty), fx.max(tx), fy.max(ty)))
    }

    /// The box grown to `to`: what it touches, picked; at an edge, the view scrolls on.
    pub(super) fn marquee_to(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(m) = &mut self.marquee else { return };
        m.to = to;
        self.marquee_pick(cx);
        self.marquee_edge(cx);
    }

    /// Picks what the box touches.
    fn marquee_pick(&mut self, cx: &mut Context<Self>) {
        let (Some(m), Some(b), Some(seq)) =
            (self.marquee.as_ref(), *self.timeline_bounds.borrow(), self.seq().cloned())
        else {
            return;
        };
        let base = m.base.clone();
        let Some((x0, y0, x1, y1)) = self.marquee_box() else { return };
        // a click without a drag picks nothing
        if !self.marquee_shown() {
            return;
        }
        let left = f32::from(b.origin.x) + HEADER_W;
        let mut picked = base;
        for (ti, track) in seq.tracks.iter().enumerate() {
            let Some(top) = self.track_top(ti) else { continue };
            let h = self.row_h(track);
            if top + h - 3.0 < y0 || top + 3.0 > y1 {
                continue;
            }
            for c in &track.clips {
                let (cx0, cx1) = (left + self.x_of(c.start_ms), left + self.x_of(c.end_ms()));
                if cx1 >= x0 && cx0 <= x1 && !picked.contains(&c.id) {
                    picked.push(c.id);
                }
            }
        }
        if picked != self.picked {
            self.selected = picked.last().copied();
            self.picked = picked;
        }
        cx.notify();
    }

    /// Whether the box has been dragged far enough to be one (not a click).
    fn marquee_shown(&self) -> bool {
        let (Some(m), Some((fx, fy))) = (self.marquee.as_ref(), self.marquee_from()) else { return false };
        (f32::from(m.to.x) - fx).abs() >= 3.0 || (f32::from(m.to.y) - fy).abs() >= 3.0
    }

    /// How fast the view scrolls under the box (px a second, across and down): the pointer
    /// at or past an edge of the tracks, and only where there's somewhere to go.
    fn marquee_velocity(&self) -> (f32, f32) {
        let (Some(m), Some((l, t, r, b))) = (self.marquee.as_ref(), self.lanes_rect()) else { return (0.0, 0.0) };
        if !self.marquee_shown() {
            return (0.0, 0.0);
        }
        let mut vx = edge_speed(f32::from(m.to.x), l, r);
        let mut vy = edge_speed(f32::from(m.to.y), t, b);
        if vx < 0.0 && self.scroll_ms <= 0.0 {
            vx = 0.0;
        }
        // along time: on to a little past the end
        let end = self.seq().map_or(0, |s| s.duration_ms()) as f32;
        let shown = (r - l) / self.pps() * 1000.0;
        if vx > 0.0 && self.scroll_ms + shown >= end + shown * 0.5 {
            vx = 0.0;
        }
        let y = self.scroll_y();
        if (vy < 0.0 && y <= 0.0) || (vy > 0.0 && y >= self.max_scroll_y()) {
            vy = 0.0;
        }
        (vx, vy)
    }

    /// With the pointer at an edge, scrolls the view on, frame by frame, until it leaves the
    /// edge, the view can't go further or the box is let go.
    fn marquee_edge(&mut self, cx: &mut Context<Self>) {
        let moving = self.marquee_velocity() != (0.0, 0.0);
        let Some(m) = &mut self.marquee else { return };
        if !moving || m.scrolling {
            return;
        }
        m.scrolling = true;
        cx.spawn(async move |this, cx| {
            let mut last = std::time::Instant::now();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
                let go = this
                    .update(cx, |this, cx| {
                        let (vx, vy) = this.marquee_velocity();
                        let now = std::time::Instant::now();
                        let dt = now.duration_since(last).as_secs_f32().min(0.05);
                        last = now;
                        if (vx, vy) == (0.0, 0.0) {
                            if let Some(m) = &mut this.marquee {
                                m.scrolling = false;
                            }
                            return false;
                        }
                        this.scroll_ms = (this.scroll_ms + vx * dt / this.pps() * 1000.0).max(0.0);
                        this.scroll_y = (this.scroll_y() + vy * dt).clamp(0.0, this.max_scroll_y());
                        this.marquee_pick(cx);
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn end_marquee(&mut self, cx: &mut Context<Self>) {
        if self.marquee.take().is_some() {
            cx.notify();
        }
    }

    /// The box, drawn over the tracks.
    pub(super) fn marquee_overlay(&self) -> Option<AnyElement> {
        if !self.marquee_shown() {
            return None;
        }
        let b = (*self.timeline_bounds.borrow())?;
        let (l, t, r, bt) = self.lanes_rect()?;
        let (x0, y0, x1, y1) = self.marquee_box()?;
        let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
        // only what shows: the rest is scrolled out of view
        let (x0, y0, x1, y1) = (x0.max(l) - ox, y0.max(t) - oy, x1.min(r) - ox, y1.min(bt) - oy);
        Some(
            div()
                .absolute()
                .left(px(x0))
                .top(px(y0))
                .w(px((x1 - x0).max(1.0)))
                .h(px((y1 - y0).max(1.0)))
                .bg(rgba(0x3B82F626))
                .border_1()
                .border_color(rgba(0x60A5FAE0))
                .into_any_element(),
        )
    }

    /// Moves every picked clip by the grabbed one's move (`start` its new start), from where
    /// they were when the drag began; nothing moves if one can't.
    pub(super) fn move_picked(&mut self, grabbed: Id, start: u64) -> bool {
        let Some(before) = self
            .drag_before
            .as_ref()
            .and_then(|v| v.canvases.iter().chain(v.compounds.iter()).find(|c| c.id == v.canvas))
            .map(|c| c.sequence.clone())
        else {
            return false;
        };
        let picked = self.picked_clips();
        if picked.len() < 2 || !picked.contains(&grabbed) {
            return false;
        }
        let Some(was) = before.clip(grabbed).map(|c| c.start_ms) else { return false };
        let delta = start as i64 - was as i64;
        let mut s = before.clone();
        let mut moves: Vec<(Id, usize, u64)> = picked
            .iter()
            .filter_map(|id| {
                let (t, _) = before.find(*id)?;
                let c = before.clip(*id)?;
                Some((*id, t, (c.start_ms as i64 + delta).max(0) as u64))
            })
            .collect();
        // the ones ahead first, so none runs into another that's moving
        moves.sort_by_key(|(id, _, _)| before.clip(*id).map_or(0, |c| c.start_ms));
        if delta > 0 {
            moves.reverse();
        }
        let ok = moves.iter().all(|(id, t, at)| s.move_clip(*id, *t, *at));
        if let Some(seq) = self.sequence_mut() {
            *seq = if ok { s } else { before };
        }
        true
    }
}
