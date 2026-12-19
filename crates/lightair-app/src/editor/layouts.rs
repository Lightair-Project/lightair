//! The layouts track (docs/plans/camera-layouts-track.md): a lane under the zoom track with
//! stretches that arrange a take's camera and screen as a layout: the screen alone, the camera in
//! a bubble, side by side, the camera alone, the camera cut out in a corner (lightair-render's
//! `Sequence::layouts`, timeline time). A stretch that starts where the one before ends glides
//! in from it (the bolt on the seam). The camera is the clip marked as the take's camera (a
//! Studio take's camera is marked when it's added; any video can be, in its Video tab). Right-
//! click the lane or use the header's + to add one at the playhead; drag a stretch to move it,
//! its edges to trim it (a seam moves both sides). The inspector switches its layout and sets
//! how it looks and how it glides in.

use super::looks::{label, label_hint, with_hint};
use super::*;
use gpui_kit::component::menu::PopupMenu;
use lightair_render::edit::{CamLayout, CamStyle, Corner, LayoutKind};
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
    }
}

fn icon(k: LayoutKind) -> &'static str {
    match k {
        LayoutKind::Screen => "monitor",
        LayoutKind::Bubble => "circle-user",
        LayoutKind::SideBySide => "columns-2",
        LayoutKind::Camera => "video",
        LayoutKind::Cutout => "square-user",
    }
}

/// A small picture of a layout (78×44), as the menu and the inspector's tiles show it.
fn mini(k: LayoutKind, style: &CamStyle) -> Div {
    let (w, h) = (78.0_f32, 44.0_f32);
    let a = CamLayout { style: *style, ..CamLayout::new(0, 1, k) }.arrange((w, h), 16.0 / 9.0);
    let screen = a.screen.unwrap_or((w * 0.1, h * 0.12, w * 0.8, h * 0.76));
    let backdrop = if k == LayoutKind::SideBySide { rgb(0x141414) } else { rgb(0x2C3A6B) };
    let mut d = div().relative().flex_none().w(px(w)).h(px(h)).rounded(px(5.)).overflow_hidden().bg(backdrop).child(
        div()
            .absolute()
            .left(px(screen.0))
            .top(px(screen.1))
            .w(px(screen.2))
            .h(px(screen.3))
            .rounded(px(3.))
            .bg(if k == LayoutKind::SideBySide { rgb(0x2C3A6B) } else { rgb(0x1E1E21) }),
    );
    if a.camera_opacity > 0.0 {
        let (x, y, cw, ch) = a.camera;
        let r = a.radius * cw.min(ch);
        d = d.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(cw))
                .h(px(ch))
                .rounded(px(r))
                .overflow_hidden()
                .bg(rgb(0x4A3C32))
                .when(k == LayoutKind::Bubble, |d| d.border_1().border_color(rgb(0xFFFFFF)))
                .flex()
                .items_end()
                .justify_center()
                .child(div().w(relative(0.46)).h(relative(0.66)).rounded_t(px(ch)).bg(rgb(0xB58A6B))),
        );
    }
    d
}

impl EditSession {
    fn layouts(&self) -> Vec<CamLayout> {
        self.seq().map(|s| s.layouts.clone()).unwrap_or_default()
    }

    /// A take's camera is in the canvas (or layouts are): the layouts lane shows.
    pub(super) fn has_layouts_lane(&self) -> bool {
        self.seq().is_some_and(|s| {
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
        Some((i, *self.seq()?.layouts.get(i)?))
    }

    pub(super) fn pick_layout(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if i.is_some() {
            self.pick_only(None);
            self.zoom_sel = None;
        }
        self.layout_sel = i;
        // to the stretch, so its layout is in the player
        if let Some(l) = i.and_then(|i| self.layouts().get(i).copied())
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
            let l = layouts[i];
            if t < l.start_ms + SHORTEST || l.end_ms < t + SHORTEST {
                self.change(|s| s.layouts[i].kind = kind, cx);
                self.pick_layout(Some(i), cx);
                return;
            }
            let new = CamLayout { start_ms: t, kind, ..l };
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
        self.change(
            |s| {
                s.layouts.push(new);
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
        let Some(l) = layouts.get(index).copied() else { return };
        let total = self.seq().map_or(0, |s| s.duration_ms()).max(l.end_ms);
        let prev = index.checked_sub(1).and_then(|p| layouts.get(p).copied());
        let next = layouts.get(index + 1).copied();
        let (lo, hi) = (prev.map_or(0, |p| p.end_ms), next.map_or(total, |n| n.start_ms));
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
    fn add_menu(ed: WeakEntity<Self>, mut m: PopupMenu) -> PopupMenu {
        for k in LayoutKind::ALL {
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
        for (index, l) in layouts.iter().copied().enumerate() {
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
                .child(ui::icon(icon(l.kind)).size(px(11.)).opacity(0.85))
                .child(div().whitespace_nowrap().child(l.kind.name()))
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
                    move |m, _, _| {
                        let ed = ed.clone();
                        m.item(PopupMenuItem::new("Delete layout").icon(ui::icon("trash")).on_click(move |_, _, cx| {
                            if let Some(e) = ed.upgrade() {
                                e.update(cx, |e, cx| {
                                    e.delete_layout(cx);
                                });
                            }
                        }))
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
        for (index, l) in layouts.iter().copied().enumerate().skip(1) {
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
                move |m, _, _| Self::add_menu(ed.clone(), m)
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
                        move |m, _, _| Self::add_menu(ed.clone(), m)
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
        let (i, l) = self.picked_layout()?;
        let head = self.inspector_head(
            "layers",
            "Layout".into(),
            format!("{} · {:.1} s", l.kind.name(), (l.end_ms - l.start_ms) as f32 / 1000.0),
        );
        let s = l.style;
        // the five, three and two
        let tile = |k: LayoutKind, cx: &mut Context<Self>| {
            let on = k == l.kind;
            div()
                .id(SharedString::from(format!("ed-layout-tile-{}", k.name())))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .py_1p5()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_raised()))
                .when(!on, |d| d.hover(|d| d.bg(tok::bg_app())))
                .child(mini(k, &s).border_1().border_color(if on { tok::text() } else { tok::border() }))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(if on { tok::text() } else { tok::text_secondary() })
                        .child(k.name()),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.change_layout(|l| l.kind = k, cx)))
        };
        let row = |ks: &[LayoutKind], cx: &mut Context<Self>| {
            let mut r = div().flex().gap_0p5();
            for k in ks {
                r = r.child(tile(*k, cx).flex_1().min_w_0());
            }
            for _ in ks.len()..3 {
                r = r.child(div().flex_1());
            }
            r
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_4()
            .child(label_hint(
                "LAYOUT",
                "Arranges the take's camera and screen from here to the stretch's end. Drag a stretch on the layouts track to move it, its edges to trim it.",
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .mx(px(-6.))
                    .child(row(&[LayoutKind::Screen, LayoutKind::Bubble, LayoutKind::SideBySide], cx))
                    .child(row(&[LayoutKind::Camera, LayoutKind::Cutout], cx)),
            );
        match l.kind {
            LayoutKind::Bubble => {
                body = body
                    .child(self.corner_row(s.corner, false, cx))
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
            LayoutKind::SideBySide => {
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
                        "How much of the width the screen takes. The camera has the rest.",
                    ))
                    .child(self.style_percent("ed-layout-gap", "Gap", s.gap, (0.0, 0.1), |s, v| s.gap = v, cx));
            }
            LayoutKind::Cutout => {
                body = body
                    .child(self.corner_row(s.corner, true, cx))
                    .child(with_hint(
                        self.style_percent("ed-layout-size", "Size", s.size, (0.12, 0.34), |s, v| s.size = v, cx).flex_1(),
                        "The camera stands in the corner without its background where its clip has a key (Compose › Key: a green screen).",
                    ));
            }
            LayoutKind::Screen | LayoutKind::Camera => {}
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
        // the camera's own: folded to a summary
        let summary =
            format!("{}{}", if s.circle { "Circle" } else { "Rounded" }, if s.mirror { " · Mirrored" } else { "" });
        let camera_body = div()
            .flex()
            .flex_col()
            .gap_1p5()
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
                            .child("Shape"),
                    )
                    .child(self.segmented(
                        "ed-layout-shape".into(),
                        &[("Circle", true), ("Rounded", false)],
                        s.circle,
                        |this, v, cx| this.change_layout(|l| l.style.circle = v, cx),
                        cx,
                    )),
            )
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
                            .child("Mirror"),
                    )
                    .child(div().flex_1())
                    .child(ui::switch_small("ed-layout-mirror", s.mirror).on_click(
                        cx.listener(move |this, _, _, cx| this.change_layout(|l| l.style.mirror = !s.mirror, cx)),
                    )),
            );
        body = body
            .child(self.fold("camera", "Camera", summary, cx))
            .child(ui::motion::reveal("ed-layout-camera", 8., self.look_open.contains("camera"), move || camera_body))
            .child(
                div().flex().pt_2().child(
                    Button::new("ed-layout-del")
                        .label("Delete layout")
                        .icon(ui::icon("trash"))
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.delete_layout(cx);
                        })),
                ),
            );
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
}
