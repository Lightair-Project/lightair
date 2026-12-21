//! The layouts track (docs/plans/camera-layouts-track.md): a lane under the zoom track with
//! stretches that arrange a take's camera and screen as a layout: the screen alone, the camera in
//! a bubble, side by side, the camera alone, the camera cut out in a corner (lightair-render's
//! `Sequence::layouts`, timeline time). A stretch that starts where the one before ends glides
//! in from it (the bolt on the seam). The camera is the clip marked as the take's camera (a
//! Studio take's camera is marked when it's added; any video can be, in its Video tab). Right-
//! click the lane or use the header's + to add one at the playhead; drag a stretch to move it,
//! its edges to trim it (a seam moves both sides). The inspector switches its layout and sets
//! how it looks and how it glides in.

use super::looks::{label, label_hint, line, with_hint};
use super::*;
use gpui_kit::component::menu::PopupMenu;
use lightair_render::edit::{CamLayout, CamStyle, Corner, CustomLayout, LayoutKind, camera_letter};
use lightair_render::sequence::{Clip, TakeRole};

pub(super) const LAYOUT_H: f32 = 34.0;
/// A stretch at least this long (ms).
const SHORTEST: u64 = 300;

/// Which part of a stretch is dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum LayoutPart {
    /// The whole stretch, held `grab` ms after its start.
    Body {
        grab: u64,
    },
    Start,
    End,
}

/// Each layout's colour on the lane (the design's).
fn colour(k: LayoutKind) -> u32 {
    match k {
        LayoutKind::Screen => 0x2E4B6B,
        LayoutKind::Bubble => 0x3F5E4C,
        LayoutKind::SideBySide => 0x5B4A7A,
        LayoutKind::Camera => 0x7A5A3A,
        LayoutKind::Cutout => 0x6B3A5A,
        LayoutKind::TwoBubbles => 0x3F6B5E,
        LayoutKind::Duo => 0x6B4E3A,
        LayoutKind::DuoScreen => 0x4E4A7A,
        LayoutKind::Pip => 0x7A4E3A,
        LayoutKind::Grid => 0x5A5A3A,
        LayoutKind::Row => 0x3A5A7A,
        LayoutKind::Yours => 0x5A3A6B,
    }
}

/// Each camera's colour (A first), on chips, tiles and the speaker bars.
pub(super) const CAM_COLOURS: [u32; 6] = [0xC2643C, 0x3C8F6F, 0x7B5BC2, 0xB8913A, 0x3A7DB8, 0x9C4A6E];

pub(super) fn cam_colour(i: usize) -> u32 {
    CAM_COLOURS[i % CAM_COLOURS.len()]
}

/// A camera's letter on a small round chip in its colour.
pub(super) fn cam_dot(i: usize, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(rgb(cam_colour(i)))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.6))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(0xFFFFFF))
        .child(camera_letter(i).to_string())
}

fn icon(k: LayoutKind) -> &'static str {
    match k {
        LayoutKind::Screen => "monitor",
        LayoutKind::Bubble => "circle-user",
        LayoutKind::SideBySide => "columns-2",
        LayoutKind::Camera => "video",
        LayoutKind::Cutout => "square-user",
        LayoutKind::TwoBubbles => "users",
        LayoutKind::Duo => "columns-2",
        LayoutKind::DuoScreen => "layout-panel-left",
        LayoutKind::Pip => "picture-in-picture-2",
        LayoutKind::Grid => "layout-grid",
        LayoutKind::Row => "rows-3",
        LayoutKind::Yours => "layout-dashboard",
    }
}

/// A small picture of a layout (78×44), as the menu and the inspector's tiles show it, with
/// `cameras` cameras (each in its colour, its letter on it).
pub(super) fn mini(k: LayoutKind, style: &CamStyle, cameras: usize, custom: Option<&CustomLayout>, stretch: Option<&CamLayout>) -> Div {
    let (w, h) = (78.0_f32, 44.0_f32);
    let n = cameras.max(k.needs()).max(1);
    // as the stretch would show it: its chosen cameras, and its speaker at its start
    let at = stretch.map_or(0, |s| s.start_ms);
    let l = CamLayout {
        style: *style,
        custom: custom.map(|c| c.id),
        cams: stretch.map(|s| s.cams.clone()).unwrap_or_default(),
        follow: stretch.and_then(|s| s.follow.clone()),
        ..CamLayout::new(at, at + 1, k)
    };
    let a = l.arrange_at((w, h), 16.0 / 9.0, 0.5, n, at, custom);
    let mut d = div().relative().flex_none().w(px(w)).h(px(h)).rounded(px(5.)).overflow_hidden().bg(rgb(0x141414));
    if a.screen_shown > 0.0 {
        let screen = a.screen.unwrap_or((0.0, 0.0, w, h));
        d = d.child(
            div()
                .absolute()
                .left(px(screen.0))
                .top(px(screen.1))
                .w(px(screen.2))
                .h(px(screen.3))
                .rounded(px(if a.screen.is_some() { 3. } else { 0. }))
                .bg(rgb(0x2C3A6B)),
        );
    }
    // larger first, so a bubble sits over a full frame
    let mut shown: Vec<(usize, lightair_render::edit::Slot)> =
        (0..n).map(|i| (i, a.camera(i))).filter(|(_, s)| s.opacity > 0.0).collect();
    shown.sort_by(|p, q| (q.1.rect.2 * q.1.rect.3).total_cmp(&(p.1.rect.2 * p.1.rect.3)));
    for (i, slot) in shown {
        let (x, y, cw, ch) = slot.rect;
        d = d.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(cw))
                .h(px(ch))
                .rounded(px(slot.radius * cw.min(ch)))
                .bg(rgb(cam_colour(i)))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((ch * 0.4).clamp(6.0, 10.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xFFFFFF))
                .child(camera_letter(i).to_string()),
        );
    }
    d
}

/// Settings › Editor's "Camera layouts lane", read when the Editor opens.
pub(super) struct LayoutsLane(pub bool);

impl Default for LayoutsLane {
    fn default() -> Self {
        LayoutsLane(crate::prefs::load_from(&crate::prefs::path()).editor.layouts_lane)
    }
}

impl EditSession {
    /// Settings › Editor's "Camera layouts lane" switched: the lane (and its inspector) shown or
    /// hidden; layouts already in the project keep playing either way.
    pub fn set_layouts_lane(&mut self, on: bool, cx: &mut Context<Self>) {
        self.layouts_lane.0 = on;
        if !on {
            self.layout_sel = None;
        }
        cx.notify();
    }

    fn layouts(&self) -> Vec<CamLayout> {
        self.seq().map(|s| s.layouts.clone()).unwrap_or_default()
    }

    /// A take's camera is in the canvas (or layouts are): the layouts lane shows, when Settings ›
    /// Editor has it on.
    pub(super) fn has_layouts_lane(&self) -> bool {
        self.layouts_lane.0
            && self.seq().is_some_and(|s| {
                !s.layouts.is_empty()
                    || s.tracks
                        .iter()
                        .filter(|t| t.kind == TrackKind::Video)
                        .flat_map(|t| &t.clips)
                        .any(|c| c.role == Some(TakeRole::Camera))
            })
    }

    /// The take's cameras' spans on the timeline (where layouts do something).
    fn camera_spans(&self) -> Vec<(u64, u64)> {
        let Some(s) = self.seq() else { return Vec::new() };
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video && !t.hidden)
            .flat_map(|t| &t.clips)
            .filter(|c| c.role == Some(TakeRole::Camera))
            .map(|c| (c.start_ms, c.end_ms()))
            .collect()
    }

    pub(super) fn picked_layout(&self) -> Option<(usize, CamLayout)> {
        let i = self.layout_sel?;
        Some((i, self.seq()?.layouts.get(i)?.clone()))
    }

    pub(super) fn pick_layout(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if i.is_some() {
            self.pick_only(None);
            self.zoom_sel = None;
        }
        self.layout_sel = i;
        // to the stretch, so its layout is in the player
        if let Some(l) = i.and_then(|i| self.layouts().get(i).cloned())
            && (self.playhead < l.start_ms || self.playhead >= l.end_ms)
        {
            self.seek(l.start_ms + (l.end_ms - l.start_ms) / 2, cx);
        }
        cx.notify();
    }

    /// A `kind` layout added at timeline time `t`: inside a stretch, it starts there (the
    /// stretch ends where it starts; at the stretch's very start, the stretch takes the layout);
    /// elsewhere up to the next stretch or the camera's end. Picked.
    pub(super) fn add_layout_at(&mut self, t: u64, kind: LayoutKind, cx: &mut Context<Self>) {
        let layouts = self.layouts();
        let total = self.seq().map_or(0, |s| s.duration_ms());
        let at = layouts.iter().position(|l| l.start_ms <= t && t < l.end_ms);
        if let Some(i) = at {
            let l = layouts[i].clone();
            if t < l.start_ms + SHORTEST || l.end_ms < t + SHORTEST {
                self.change(|s| s.layouts[i].kind = kind, cx);
                self.pick_layout(Some(i), cx);
                return;
            }
            let new = CamLayout { start_ms: t, kind, follow: None, ..l };
            self.change(
                |s| {
                    s.layouts[i].end_ms = t;
                    s.layouts.insert(i + 1, new);
                },
                cx,
            );
            self.pick_layout(Some(i + 1), cx);
            return;
        }
        let next = layouts.iter().map(|l| l.start_ms).filter(|st| *st > t).min().unwrap_or(u64::MAX);
        // the camera's end, else the canvas's
        let span_end = self.camera_spans().iter().filter(|(a, b)| *a <= t && t < *b).map(|(_, b)| *b).max();
        let end = span_end.unwrap_or(total).min(next).min(total.max(t + SHORTEST));
        if end < t + SHORTEST {
            self.note = Some("No room for a layout there.".into());
            cx.notify();
            return;
        }
        // in the style of the stretch before it
        let style =
            layouts.iter().rev().find(|l| l.end_ms <= t).or(layouts.first()).map(|l| l.style).unwrap_or_default();
        let new = CamLayout { style, ..CamLayout::new(t, end, kind) };
        let first = layouts.is_empty();
        self.change(
            |s| {
                // the first layout: from now on the layouts place the take's cameras, and their
                // own transform is what's moved on top (nothing, to start)
                if first {
                    for c in s.tracks.iter_mut().flat_map(|tr| tr.clips.iter_mut()) {
                        if c.role == Some(TakeRole::Camera) {
                            c.transform = lightair_render::sequence::Transform {
                                opacity: c.transform.opacity,
                                ..Default::default()
                            };
                            c.keyframes.clear();
                        }
                    }
                }
                s.layouts.push(new.clone());
                s.layouts.sort_by_key(|l| l.start_ms);
            },
            cx,
        );
        let i = self.layouts().iter().position(|l| *l == new);
        self.pick_layout(i, cx);
    }

    /// The picked stretch changed.
    pub(super) fn change_layout(&mut self, f: impl FnOnce(&mut CamLayout), cx: &mut Context<Self>) {
        let Some(i) = self.layout_sel else { return };
        self.change(
            |s| {
                if let Some(l) = s.layouts.get_mut(i) {
                    f(l);
                }
            },
            cx,
        );
        // a layout of your own with a Speaker slot: it follows whoever's loudest over the
        // stretch, worked out once as Follow's cuts are
        if let Some((_, l)) = self.picked_layout()
            && l.follow.is_none()
            && l.kind == LayoutKind::Yours
            && l.custom
                .and_then(|id| self.seq()?.custom_layout(id).cloned())
                .is_some_and(|c| c.ratios.iter().any(|(_, sl)| sl.iter().any(|s| s.shows == lightair_render::edit::SlotShows::Speaker)))
        {
            self.set_follow(true, cx);
        }
    }

    /// Deletes the picked stretch: true if there was one.
    pub(super) fn delete_layout(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.layout_sel.take() else { return false };
        self.change(
            |s| {
                if i < s.layouts.len() {
                    s.layouts.remove(i);
                }
            },
            cx,
        );
        true
    }

    /// A stretch dragged to timeline time `t`: moved between its neighbours, or an edge
    /// trimmed (an edge on a seam moves the neighbour's too).
    pub(super) fn drag_layout(&mut self, index: usize, part: LayoutPart, t: u64) {
        let layouts = self.layouts();
        let Some(l) = layouts.get(index).cloned() else { return };
        let total = self.seq().map_or(0, |s| s.duration_ms()).max(l.end_ms);
        let prev = index.checked_sub(1).and_then(|p| layouts.get(p).cloned());
        let next = layouts.get(index + 1).cloned();
        let (lo, hi) = (prev.as_ref().map_or(0, |p| p.end_ms), next.as_ref().map_or(total, |n| n.start_ms));
        let len = l.end_ms - l.start_ms;
        let (mut start, mut end) = (l.start_ms, l.end_ms);
        let (mut prev_end, mut next_start) = (None, None);
        match part {
            LayoutPart::Body { grab } => {
                start = t.saturating_sub(grab).clamp(lo, hi.saturating_sub(len).max(lo));
                end = start + len;
            }
            LayoutPart::Start => match prev.filter(|p| p.end_ms == l.start_ms) {
                // a seam: both sides
                Some(p) => {
                    start = t.clamp(p.start_ms + SHORTEST, l.end_ms.saturating_sub(SHORTEST));
                    prev_end = Some(start);
                }
                None => start = t.clamp(lo, l.end_ms.saturating_sub(SHORTEST)),
            },
            LayoutPart::End => match next.filter(|n| n.start_ms == l.end_ms) {
                Some(n) => {
                    end = t.clamp(l.start_ms + SHORTEST, n.end_ms.saturating_sub(SHORTEST));
                    next_start = Some(end);
                }
                None => end = t.clamp(l.start_ms + SHORTEST, hi),
            },
        }
        if (start, end) == (l.start_ms, l.end_ms) {
            return;
        }
        // (a drag: one undo step when it ends)
        if let Some(s) = self.sequence_mut() {
            if let Some(l) = s.layouts.get_mut(index) {
                l.start_ms = start;
                l.end_ms = end;
            }
            if let (Some(e), Some(p)) = (prev_end, index.checked_sub(1).and_then(|p| s.layouts.get_mut(p))) {
                p.end_ms = e;
            }
            if let (Some(st), Some(n)) = (next_start, s.layouts.get_mut(index + 1)) {
                n.start_ms = st;
            }
        }
        self.after_drag_change();
    }

    /// The five layouts as menu items, each adding one at the playhead.
    fn add_menu(ed: WeakEntity<Self>, mut m: PopupMenu, cams: usize) -> PopupMenu {
        // (only the layouts there are enough cameras for)
        for k in LayoutKind::ALL.into_iter().filter(|k| *k != LayoutKind::Yours && k.needs() <= cams.max(1)) {
            let ed = ed.clone();
            m = m.item(PopupMenuItem::new(k.name()).icon(ui::icon(icon(k))).on_click(move |_, _, cx| {
                if let Some(e) = ed.upgrade() {
                    e.update(cx, |e, cx| {
                        let t = e.playhead;
                        e.add_layout_at(t, k, cx)
                    });
                }
            }));
        }
        m
    }

    /// The layouts lane, under the zoom track.
    pub(super) fn layout_lane(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_layouts_lane() {
            return None;
        }
        let mut lane =
            div().id("ed-layout-lane").relative().flex_1().h_full().overflow_hidden().cursor(CursorStyle::PointingHand);
        // where the take's camera is
        for (a, b) in self.camera_spans() {
            let (l, w) = (self.x_of(a), (b - a) as f32 / 1000.0 * self.pps());
            lane = lane.child(
                div().absolute().top(px(5.)).bottom(px(5.)).left(px(l)).w(px(w)).rounded(px(5.)).bg(tok::wash_faint()),
            );
        }
        let picked = self.layout_sel;
        let layouts = self.layouts();
        let cams = self.cameras_n();
        for (index, l) in layouts.iter().cloned().enumerate() {
            let (left, width) =
                (self.x_of(l.start_ms), ((l.end_ms - l.start_ms) as f32 / 1000.0 * self.pps()).max(6.0));
            if left > 4000.0 || left + width < 0.0 {
                continue;
            }
            let on = picked == Some(index);
            let mut block = div()
                .id(SharedString::from(format!("ed-layout-{index}-{}", l.start_ms)))
                .absolute()
                .top(px(4.))
                .bottom(px(4.))
                .left(px(left))
                // (a hair apart from the next on a seam, so the two read as two)
                .w(px((width - 2.0).max(4.0)))
                .rounded(px(5.))
                .bg(rgb(colour(l.kind)))
                .border_1()
                .border_color(if on { rgb(0xFFFFFF) } else { rgba(0x00000000) })
                .overflow_hidden()
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .text_size(px(11.))
                .text_color(rgb(0xFFFFFF))
                .cursor(CursorStyle::OpenHand)
                .child(
                    ui::icon(if l.follow.is_some() { "audio-lines" } else { icon(l.kind) }).size(px(11.)).opacity(0.85),
                )
                .child(div().whitespace_nowrap().child(if l.follow.is_some() {
                    format!("Follow · {}", self.layout_name(&l))
                } else {
                    self.layout_name(&l)
                }))
                .children(self.layout_places(&l, cams).into_iter().map(|c| cam_dot(c, 13.)))
                .children(l.follow.as_ref().map(|f| {
                    // who's on, under the stretch: a bar in each speaker's colour
                    let len = (l.end_ms - l.start_ms).max(1) as f32;
                    let mut bars = div().absolute().left_0().right_0().bottom_0().h(px(3.));
                    let cuts: Vec<(u64, u8)> = f.cuts.iter().copied().filter(|c| c.0 < l.end_ms).collect();
                    for (n, (at, cam)) in cuts.iter().enumerate() {
                        let a = at.max(&l.start_ms) - l.start_ms;
                        let b = cuts.get(n + 1).map_or(l.end_ms, |c| c.0.min(l.end_ms)) - l.start_ms;
                        bars = bars.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(a as f32 / len))
                                .w(relative((b.saturating_sub(a)) as f32 / len))
                                .bg(rgb(cam_colour(*cam as usize))),
                        );
                    }
                    bars
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.pick_layout(Some(index), cx);
                        let Some(t) = this.time_at(ev.position.x) else { return };
                        let x = this.x_of(t);
                        let (a, b) = (this.x_of(l.start_ms), this.x_of(l.end_ms));
                        let part = if x - a < EDGE {
                            LayoutPart::Start
                        } else if b - x < EDGE {
                            LayoutPart::End
                        } else {
                            LayoutPart::Body { grab: t.saturating_sub(l.start_ms) }
                        };
                        this.begin_drag(Drag::Layout { index, part });
                    }),
                )
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.pick_layout(Some(index), cx)))
                .context_menu({
                    let ed = cx.entity().downgrade();
                    let follows = l.follow.is_some();
                    move |m, _, _| {
                        let (a, b, c) = (ed.clone(), ed.clone(), ed.clone());
                        let m = if follows {
                            m.item(PopupMenuItem::new("Make these cuts fixed").icon(ui::icon("scissors")).on_click(
                                move |_, _, cx| {
                                    if let Some(e) = a.upgrade() {
                                        e.update(cx, |e, cx| e.fix_follow_cuts(index, cx));
                                    }
                                },
                            ))
                        } else {
                            m
                        };
                        m.item(PopupMenuItem::new("Edit a copy").icon(ui::icon("copy")).on_click(move |_, _, cx| {
                            if let Some(e) = b.upgrade() {
                                e.update(cx, |e, cx| e.open_layout_maker_from(index, cx));
                            }
                        }))
                        .item(
                            PopupMenuItem::new("Delete layout").icon(ui::icon("trash")).on_click(move |_, _, cx| {
                                if let Some(e) = c.upgrade() {
                                    e.update(cx, |e, cx| {
                                        e.delete_layout(cx);
                                    });
                                }
                            }),
                        )
                    }
                });
            for left_edge in [true, false] {
                block = block.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .when(left_edge, |d| d.left_0())
                        .when(!left_edge, |d| d.right_0())
                        .w(px(EDGE))
                        .cursor(CursorStyle::ResizeLeftRight),
                );
            }
            lane = lane.child(block);
        }
        // the Move on each seam: a bolt (a cut when it takes no time); a click picks the
        // stretch it moves into
        for (index, l) in layouts.iter().cloned().enumerate().skip(1) {
            if layouts[index - 1].end_ms != l.start_ms {
                continue;
            }
            let x = self.x_of(l.start_ms);
            if !(0.0..4000.0).contains(&x) {
                continue;
            }
            lane = lane.child(
                div()
                    .id(("ed-layout-move", index))
                    .absolute()
                    .top(px(7.))
                    .left(px(x - 10.0))
                    .w(px(18.))
                    .h(px(20.))
                    .rounded(px(5.))
                    .bg(tok::bg_raised())
                    .border_1()
                    .border_color(tok::border_strong())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(
                        ui::icon(if l.move_ms > 0 { "zap" } else { "scissors" }).size(px(10.)).text_color(tok::text()),
                    )
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(if l.move_ms > 0 {
                            format!("Move · {:.1} s", l.move_ms as f32 / 1000.0)
                        } else {
                            "Cut".to_string()
                        })
                        .build(w, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pick_layout(Some(index), cx);
                        }),
                    ),
            );
        }
        let lane = lane
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    // the lane's empty space: nothing picked, the playhead there
                    cx.stop_propagation();
                    this.pick_layout(None, cx);
                    if let Some(t) = this.time_at(ev.position.x) {
                        this.seek(t.min(this.seq().map_or(0, |s| s.duration_ms())), cx);
                    }
                }),
            )
            // a right-click: the playhead there, and the layouts to add
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    if let Some(t) = this.time_at(ev.position.x) {
                        this.seek(t.min(this.seq().map_or(0, |s| s.duration_ms())), cx);
                    }
                }),
            )
            .context_menu({
                let ed = cx.entity().downgrade();
                move |m, _, _| Self::add_menu(ed.clone(), m, cams)
            });
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .w(px(HEADER_W))
            .flex_none()
            .h_full()
            .px_1()
            .border_r_1()
            .border_color(tok::border())
            .child(ui::icon("layers").size(px(13.)).text_color(tok::text_tertiary()))
            .child(div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child("Layouts"))
            .child(
                Button::new("ed-layout-add")
                    .icon(ui::icon("plus"))
                    .ghost()
                    .xsmall()
                    .tooltip("Add a layout at the playhead")
                    .dropdown_menu({
                        let ed = cx.entity().downgrade();
                        move |m, _, _| Self::add_menu(ed.clone(), m, cams)
                    }),
            );
        Some(
            div()
                .flex()
                .h(px(LAYOUT_H))
                .border_b_1()
                .border_color(tok::border())
                .bg(rgba(0x3F5E4C14))
                .child(header)
                .child(lane),
        )
    }

    /// A labelled percent field for the picked stretch's style.
    fn style_percent(
        &self,
        id: &'static str,
        name: &'static str,
        v: f32,
        range: (f32, f32),
        apply: impl Fn(&mut CamStyle, f32) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        self.number(
            SharedString::from(id),
            name,
            v * 100.0,
            format!("{:.0}%", v * 100.0),
            0.2,
            1.0,
            None,
            std::rc::Rc::new(move |this: &mut Self, x: f32, cx: &mut Context<Self>| {
                let a = apply.clone();
                this.change_layout(move |l| a(&mut l.style, (x / 100.0).clamp(range.0, range.1)), cx)
            }),
            cx,
        )
    }

    /// Four corners to pick from (`sides`: only left and right, along the bottom).
    fn corner_row(&self, current: Corner, sides: bool, cx: &mut Context<Self>) -> Div {
        let corners: &[(Corner, &str)] = if sides {
            &[(Corner::BottomLeft, "Bottom left"), (Corner::BottomRight, "Bottom right")]
        } else {
            &[
                (Corner::TopLeft, "Top left"),
                (Corner::TopRight, "Top right"),
                (Corner::BottomLeft, "Bottom left"),
                (Corner::BottomRight, "Bottom right"),
            ]
        };
        let mut row = div().flex_1().flex().gap(px(3.));
        for (n, (c, name)) in corners.iter().copied().enumerate() {
            let on = c == current
                || (sides
                    && matches!(
                        (c, current),
                        (Corner::BottomLeft, Corner::TopLeft) | (Corner::BottomRight, Corner::TopRight)
                    ));
            let top = matches!(c, Corner::TopLeft | Corner::TopRight);
            let left = matches!(c, Corner::TopLeft | Corner::BottomLeft);
            row = row.child(
                div()
                    .id(("ed-layout-corner", n))
                    .flex_1()
                    .h(px(22.))
                    .p(px(4.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if on { tok::border_strong() } else { tok::border() })
                    .bg(if on { tok::bg_raised() } else { tok::bg_app() })
                    .flex()
                    .when(top, |d| d.items_start())
                    .when(!top, |d| d.items_end())
                    .when(left, |d| d.justify_start())
                    .when(!left, |d| d.justify_end())
                    .cursor_pointer()
                    .child(div().size(px(6.)).rounded_full().bg(if on { tok::text() } else { tok::text_tertiary() }))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(w, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.change_layout(|l| l.style.corner = c, cx))),
            );
        }
        div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(28.))
            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Corner"))
            .child(row)
    }

    /// The inspector for the picked stretch: its head and body.
    pub(super) fn layout_inspector(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Div)> {
        if !self.layouts_lane.0 {
            return None;
        }
        let (i, l) = self.picked_layout()?;
        let head = self.inspector_head(
            "layers",
            "Layout".into(),
            format!("{} · {:.1} s", self.layout_name(&l), (l.end_ms - l.start_ms) as f32 / 1000.0),
        );
        let s = l.style;
        let cams = self.cameras_n();
        let names = self.camera_names();
        let customs: Vec<CustomLayout> = self.seq().map(|q| q.custom_layouts.clone()).unwrap_or_default();
        // every layout there are enough cameras for, then yours, then a new one of your own
        let tile = |id: String, name: String, picture: Div, on: bool, _cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(id))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .py_1p5()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_raised()))
                .when(!on, |d| d.hover(|d| d.bg(tok::bg_app())))
                .child(picture.border_1().border_color(if on { tok::live() } else { tok::border() }))
                .child(
                    div()
                        .max_w(px(80.))
                        .truncate()
                        .text_size(px(11.))
                        .text_color(if on { tok::text() } else { tok::text_secondary() })
                        .child(name),
                )
                .flex_1()
                .min_w_0()
        };
        let mut tiles: Vec<AnyElement> = Vec::new();
        for k in LayoutKind::ALL.into_iter().filter(|k| *k != LayoutKind::Yours && k.needs() <= cams.max(1)) {
            let on = k == l.kind;
            tiles.push(
                tile(format!("ed-layout-tile-{}", k.name()), k.name().to_string(), mini(k, &s, cams, None, Some(&l)), on, cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_layout(
                            |l| {
                                l.kind = k;
                                l.custom = None;
                            },
                            cx,
                        )
                    }))
                    .into_any_element(),
            );
        }
        for c in &customs {
            let (id, on) = (c.id, l.kind == LayoutKind::Yours && l.custom == Some(c.id));
            tiles.push(
                tile(
                    format!("ed-layout-yours-{id}"),
                    c.name.clone(),
                    mini(LayoutKind::Yours, &s, cams, Some(c), Some(&l)),
                    on,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change_layout(
                        |l| {
                            l.kind = LayoutKind::Yours;
                            l.custom = Some(id);
                        },
                        cx,
                    )
                }))
                .into_any_element(),
            );
        }
        // yours kept for every project, not in this one yet
        for c in super::layout_maker::kept().into_iter().filter(|c| !customs.iter().any(|o| o.id == c.id)) {
            let id = c.id;
            let copy = c.clone();
            tiles.push(
                tile(
                    format!("ed-layout-kept-{id}"),
                    c.name.clone(),
                    mini(LayoutKind::Yours, &s, cams, Some(&c), Some(&l)),
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let copy = copy.clone();
                    this.change(
                        |q| {
                            if !q.custom_layouts.iter().any(|o| o.id == copy.id) {
                                q.custom_layouts.push(copy);
                            }
                        },
                        cx,
                    );
                    this.change_layout(
                        |l| {
                            l.kind = LayoutKind::Yours;
                            l.custom = Some(id);
                        },
                        cx,
                    )
                }))
                .into_any_element(),
            );
        }
        tiles.push(
            tile(
                "ed-layout-new".into(),
                "Yours".into(),
                div()
                    .w(px(78.))
                    .h(px(44.))
                    .rounded(px(5.))
                    .border_1()
                    .border_dashed()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::icon("plus").size(px(14.)).text_color(tok::text_secondary())),
                false,
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_layout_maker_from(i, cx)))
            .into_any_element(),
        );
        let mut grid = div().flex().flex_col().gap_0p5().mx(px(-6.));
        let mut tiles = tiles.into_iter().peekable();
        while tiles.peek().is_some() {
            let mut r = div().flex().gap_0p5();
            let mut n = 0;
            for t in tiles.by_ref().take(3) {
                r = r.child(t);
                n += 1;
            }
            for _ in n..3 {
                r = r.child(div().flex_1());
            }
            grid = grid.child(r);
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_4()
            .child(label_hint(
                "LAYOUT",
                "Arranges the canvas's cameras and screen from here to the stretch's end. Drag a stretch on the layouts track to move it, its edges to trim it.",
            ))
            .child(grid);
        // which camera each place shows
        let places = self.layout_place_names(&l, cams);
        if cams > 1 && !places.is_empty() {
            body = body.child(label_hint("CAMERAS", "Which camera each place shows. One camera is in one place only: picking one that's elsewhere swaps them."));
            let now = self.layout_places(&l, cams);
            for (p, place) in places.iter().enumerate() {
                let follows = p == 0 && l.follow.is_some();
                let mut chips = div().flex().flex_wrap().gap_1();
                for (c, name) in names.iter().enumerate() {
                    let on = now.get(p) == Some(&c) && !follows;
                    chips = chips.child(
                        div()
                            .id(SharedString::from(format!("ed-layout-cam-{p}-{c}")))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .border_1()
                            .border_color(if on { rgb(cam_colour(c)).into() } else { tok::border() })
                            .bg(if on { tok::bg_raised() } else { tok::bg_app() })
                            .child(cam_dot(c, 14.))
                            .child(
                                div()
                                    .max_w(px(70.))
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(if on { tok::text() } else { tok::text_secondary() })
                                    .child(name.clone()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.set_layout_camera(p, c, cx))),
                    );
                }
                body = body.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .min_h(px(28.))
                        .child(
                            div()
                                .w(px(64.))
                                .flex_none()
                                .pt_1()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child(place.clone()),
                        )
                        .child(if follows {
                            div()
                                .pt_1()
                                .text_size(px(11.5))
                                .text_color(tok::text_tertiary())
                                .child("Whoever's talking")
                                .into_any_element()
                        } else {
                            chips.into_any_element()
                        }),
                );
            }
            // follow the speaker
            let on = l.follow.is_some();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(28.))
                    .child(ui::switch_small("ed-layout-follow", on).on_click(cx.listener(move |this, _, _, cx| this.set_follow(!on, cx))))
                    .child(with_hint(
                        div().text_size(px(12.)).child("Follow the speaker"),
                        "The first place shows whoever's talking, from each camera's own sound track: a voice takes over once it lasts 0.6 s, and a cut holds at least 1.5 s. Right-click the stretch to make the cuts fixed.",
                    )),
            );
            if let Some(f) = &l.follow {
                let tracks = self.sound_tracks();
                for (c, name) in names.iter().enumerate() {
                    let mic = f
                        .mics
                        .get(c)
                        .and_then(|m| tracks.iter().find(|t| t.0 == *m))
                        .map_or("None".to_string(), |t| t.1.clone());
                    let options = tracks.clone();
                    let me = cx.entity().downgrade();
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_h(px(26.))
                            .child(cam_dot(c, 14.))
                            .child(
                                div()
                                    .w(px(56.))
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_secondary())
                                    .child(name.clone()),
                            )
                            .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("heard on"))
                            .child(
                                Button::new(SharedString::from(format!("ed-layout-mic-{c}")))
                                    .label(mic)
                                    .xsmall()
                                    .outline()
                                    .dropdown_caret(true)
                                    .dropdown_menu(move |mut m, _, _| {
                                        for (tid, tname) in options.clone() {
                                            let me = me.clone();
                                            m = m.item(PopupMenuItem::new(tname).on_click(move |_, _, cx| {
                                                if let Some(e) = me.upgrade() {
                                                    e.update(cx, |e, cx| e.set_follow_mic(c, tid, cx));
                                                }
                                            }));
                                        }
                                        m
                                    }),
                            ),
                    );
                }
                if self.follow_busy.get() {
                    body = body.child(line("Listening…"));
                }
            }
        }
        match l.kind {
            LayoutKind::Bubble | LayoutKind::TwoBubbles | LayoutKind::Pip => {
                body = body
                    .child(self.corner_row(s.corner, l.kind == LayoutKind::TwoBubbles, cx))
                    .child(self.style_percent("ed-layout-size", "Size", s.size, (0.08, 0.5), |s, v| s.size = v, cx))
                    .child(self.style_percent(
                        "ed-layout-margin",
                        "Margin",
                        s.margin,
                        (0.0, 0.2),
                        |s, v| s.margin = v,
                        cx,
                    ));
            }
            LayoutKind::SideBySide | LayoutKind::DuoScreen => {
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_h(px(28.))
                            .child(
                                div()
                                    .w(px(84.))
                                    .flex_none()
                                    .text_size(px(12.))
                                    .text_color(tok::text_secondary())
                                    .child("Camera side"),
                            )
                            .child(self.segmented(
                                "ed-layout-side".into(),
                                &[("Right", false), ("Left", true)],
                                s.camera_left,
                                |this, v, cx| this.change_layout(|l| l.style.camera_left = v, cx),
                                cx,
                            )),
                    )
                    .child(with_hint(
                        self.style_percent("ed-layout-split", "Split", s.split, (0.3, 0.8), |s, v| s.split = v, cx)
                            .flex_1(),
                        "How much of the width the screen takes. The cameras have the rest.",
                    ))
                    .child(self.style_percent("ed-layout-gap", "Gap", s.gap, (0.0, 0.1), |s, v| s.gap = v, cx));
            }
            LayoutKind::Duo | LayoutKind::Grid | LayoutKind::Row => {
                body = body.child(self.style_percent("ed-layout-gap", "Gap", s.gap, (0.0, 0.1), |s, v| s.gap = v, cx));
            }
            LayoutKind::Cutout => {
                body = body
                    .child(self.corner_row(s.corner, true, cx))
                    .child(with_hint(
                        self.style_percent("ed-layout-size", "Size", s.size, (0.12, 0.34), |s, v| s.size = v, cx).flex_1(),
                        "The camera stands in the corner without its background where its clip has a key (Compose › Key: a green screen).",
                    ));
            }
            LayoutKind::Screen | LayoutKind::Camera | LayoutKind::Yours => {}
        }
        // the glide in from the stretch before, when it ends where this starts
        let layouts = self.layouts();
        if i > 0 && layouts.get(i - 1).is_some_and(|p| p.end_ms == l.start_ms) {
            body = body
                .child(label("MOVE IN"))
                .child(with_hint(
                    self.number(
                        SharedString::from("ed-layout-move"),
                        "Takes",
                        l.move_ms as f32 / 1000.0,
                        format!("{:.1} s", l.move_ms as f32 / 1000.0),
                        0.01,
                        0.1,
                        Some(0.4),
                        std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            this.change_layout(|l| l.move_ms = (v.clamp(0.0, 2.0) * 1000.0).round() as u64, cx)
                        }),
                        cx,
                    )
                    .flex_1(),
                    "How long the camera and screen glide from the layout before into this one. 0 cuts at once.",
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(28.))
                        .child(
                            div()
                                .w(px(84.))
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child("Easing"),
                        )
                        .child(self.segmented(
                            "ed-layout-ease".into(),
                            &[("Smooth", 0i64), ("Springy", 1)],
                            l.ease,
                            |this, v, cx| this.change_layout(|l| l.ease = v, cx),
                            cx,
                        )),
                );
        }
        body = body.child(div().flex().pt_2().child(
            Button::new("ed-layout-del").label("Delete layout").icon(ui::icon("trash")).xsmall().outline().on_click(
                cx.listener(|this, _, _, cx| {
                    this.delete_layout(cx);
                }),
            ),
        ));
        Some((head, body))
    }

    /// In a video's Video tab: whether it's the take's camera (the layouts track arranges it;
    /// it stays its size under zooms).
    pub(super) fn camera_role_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let video = self.medium(c.media).is_some_and(|m| m.kind == MediaKind::Video && m.studio_take.is_none());
        if !video || c.content.is_some() || c.adjustment {
            return body;
        }
        let (cid, on) = (c.id, c.role == Some(TakeRole::Camera));
        body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(28.))
                .child(
                    with_hint(
                        div().text_size(px(12.)).text_color(tok::text_secondary()).child("Take's camera"),
                        "The layouts track places it (bubble, side by side, full screen), and it keeps its size when the picture zooms.",
                    )
                    .flex_1(),
                )
                .child(ui::switch_small("ed-take-camera", on).on_click(cx.listener(move |this, _, _, cx| {
                    this.change(
                        |s| {
                            if let Some(c) = s.clip_mut(cid) {
                                c.role = if on { None } else { Some(TakeRole::Camera) };
                            }
                        },
                        cx,
                    )
                }))),
        )
    }

    /// How many cameras the canvas has (clips marked as a take's camera, by medium).
    pub(super) fn cameras_n(&self) -> usize {
        self.seq().map_or(0, |s| s.cameras().len())
    }

    /// The cameras' names (A first): their media's.
    pub(super) fn camera_names(&self) -> Vec<String> {
        let Some(s) = self.seq() else { return Vec::new() };
        s.cameras()
            .iter()
            .enumerate()
            .map(|(i, m)| self.medium(*m).map_or_else(|| format!("Camera {}", camera_letter(i)), |m| m.name.clone()))
            .collect()
    }

    /// A stretch's layout's name (a layout of your own: its name).
    pub(super) fn layout_name(&self, l: &CamLayout) -> String {
        match (l.kind, l.custom.and_then(|id| self.seq().and_then(|s| s.custom_layout(id)))) {
            (LayoutKind::Yours, Some(c)) => c.name.clone(),
            _ => l.kind.name().to_string(),
        }
    }

    /// A stretch's places for cameras, by name.
    pub(super) fn layout_place_names(&self, l: &CamLayout, cams: usize) -> Vec<String> {
        let aspect = self.seq().map_or(16.0 / 9.0, |s| s.size.0 as f32 / s.size.1.max(1) as f32);
        match (l.kind, l.custom.and_then(|id| self.seq().and_then(|s| s.custom_layout(id)))) {
            (LayoutKind::Yours, Some(c)) => c.places(aspect),
            _ => l.kind.places(cams),
        }
    }

    /// Which camera each of a stretch's places shows (at its start).
    pub(super) fn layout_places(&self, l: &CamLayout, cams: usize) -> Vec<usize> {
        if cams == 0 {
            return Vec::new();
        }
        l.assignment(l.start_ms, cams, self.layout_place_names(l, cams).len())
    }

    /// The picked stretch's place `p` shows camera `c` (one elsewhere swaps with it).
    pub(super) fn set_layout_camera(&mut self, p: usize, c: usize, cx: &mut Context<Self>) {
        let Some((_, l)) = self.picked_layout() else { return };
        let cams = self.cameras_n();
        let mut now: Vec<u8> = self.layout_places(&l, cams).into_iter().map(|c| c as u8).collect();
        if p >= now.len() {
            return;
        }
        if let Some(q) = now.iter().position(|x| *x as usize == c) {
            now.swap(p, q);
        } else {
            now[p] = c as u8;
        }
        self.change_layout(|l| l.cams = now, cx);
    }

    /// The sound tracks (id, name), for picking each camera's voice.
    pub(super) fn sound_tracks(&self) -> Vec<(lightair_model::Id, String)> {
        let Some(s) = self.seq() else { return Vec::new() };
        s.tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == TrackKind::Audio)
            .map(|(i, t)| (t.id, super::docked::track_name(s, i)))
            .collect()
    }

    /// Follow the speaker on the picked stretch switched: on, each camera heard on a sound track
    /// (in order: camera A on the first with sound), and who's talking worked out.
    pub(super) fn set_follow(&mut self, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.change_layout(|l| l.follow = None, cx);
            return;
        }
        let with_sound: Vec<lightair_model::Id> = self
            .seq()
            .map(|s| {
                s.tracks.iter().filter(|t| t.kind == TrackKind::Audio && !t.clips.is_empty()).map(|t| t.id).collect()
            })
            .unwrap_or_default();
        // a remote guest's camera is heard on their own voice's track; the others take the
        // sound tracks that are left, in order
        let guest_of = |media: lightair_model::Id| self.medium(media).and_then(|m| m.guest()).map(|g| g.key);
        let voice_of = |key: &str| {
            self.seq().and_then(|s| {
                s.tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Audio)
                    .find(|t| t.clips.iter().any(|c| !c.muted && guest_of(c.media).as_deref() == Some(key)))
                    .map(|t| t.id)
            })
        };
        let cameras = self.seq().map(|s| s.cameras()).unwrap_or_default();
        let theirs: Vec<Option<lightair_model::Id>> =
            cameras.iter().map(|m| guest_of(*m).and_then(|k| voice_of(&k))).collect();
        let mut rest = with_sound.into_iter().filter(|t| !theirs.contains(&Some(*t)));
        let mics: Vec<lightair_model::Id> = theirs.iter().filter_map(|t| t.or_else(|| rest.next())).collect();
        self.change_layout(|l| l.follow = Some(lightair_render::edit::Follow { mics, cuts: Vec::new() }), cx);
        self.listen_follow(cx);
    }

    /// Camera `c`'s voice is on sound track `track`: who's talking worked out again.
    pub(super) fn set_follow_mic(&mut self, c: usize, track: lightair_model::Id, cx: &mut Context<Self>) {
        self.change_layout(
            |l| {
                if let Some(f) = l.follow.as_mut() {
                    if f.mics.len() <= c {
                        f.mics.resize(c + 1, track);
                    }
                    f.mics[c] = track;
                }
            },
            cx,
        );
        self.listen_follow(cx);
    }

    /// Who's talking over the picked stretch, worked out off the window's thread, then kept as
    /// its cuts.
    fn listen_follow(&mut self, cx: &mut Context<Self>) {
        let (Some((i, l)), Some(o)) = (self.picked_layout(), self.owned()) else { return };
        let Some(f) = l.follow.clone() else { return };
        self.follow_busy.set(true);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let cuts = cx
                .background_executor()
                .spawn(async move { lightair_render::speaker::follow(o.view(), &f.mics, l.start_ms, l.end_ms) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.follow_busy.set(false);
                this.change(
                    |s| {
                        if let Some(f) = s.layouts.get_mut(i).and_then(|l| l.follow.as_mut()) {
                            f.cuts = cuts;
                        }
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// A following stretch made into fixed ones: a stretch for each speaker's turn, that
    /// camera in the first place (one undo step).
    pub(super) fn fix_follow_cuts(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(l) = self.layouts().get(index).cloned() else { return };
        let Some(f) = l.follow.clone() else { return };
        let cams = self.cameras_n();
        let places = self.layout_place_names(&l, cams).len();
        let cuts: Vec<(u64, u8)> = f.cuts.iter().copied().filter(|c| c.0 < l.end_ms).collect();
        let mut made = Vec::new();
        for (n, (at, cam)) in cuts.iter().enumerate() {
            let start = (*at).max(l.start_ms);
            let end = cuts.get(n + 1).map_or(l.end_ms, |c| c.0.min(l.end_ms));
            if end <= start {
                continue;
            }
            let mut piece = CamLayout { start_ms: start, end_ms: end, follow: None, ..l.clone() };
            // the speaker first, the others after in their places
            let mut order: Vec<u8> = vec![*cam];
            order.extend(l.assignment(start, cams, places).into_iter().map(|c| c as u8).filter(|c| c != cam));
            piece.cams = order;
            if n > 0 {
                piece.move_ms = l.move_ms;
            }
            made.push(piece);
        }
        if made.is_empty() {
            return;
        }
        self.change(
            |s| {
                if index < s.layouts.len() {
                    s.layouts.splice(index..=index, made);
                }
            },
            cx,
        );
        self.layout_sel = Some(index);
    }
}
