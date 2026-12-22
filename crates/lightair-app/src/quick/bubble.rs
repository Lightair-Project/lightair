//! The camera's bubble on what's going to be recorded: dragged, sized by its handle, into a corner
//! when it's let go near one, round or rounded. Its buttons show while the pointer is on it.

use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::quick_take;
use lightair_model::{Shape, ShapeKind};
use lightair_platform::overlay::Frame;

use super::desk::Screen;
use super::kept::Corner;
use super::pick::Grab;
use super::surfaces::{self, Piece};
use super::{Phase, Quick, look};

/// Its side, shares of what's recorded's shorter side.
pub const LEAST: f64 = 0.12;
pub const MOST: f64 = 0.6;
/// How near a corner it goes into it.
pub const SNAP: f64 = 56.0;
/// Between it and the edges of what's recorded, in a corner.
const GAP: f64 = 14.0;
/// The room around it for its shadow and handle.
const AROUND: f64 = 16.0;
/// The rounded one's corners, a share of its side.
const ROUNDED: f64 = 0.18;
const TOOLS: (f64, f64) = (96.0, 34.0);

/// Its window, from its own place.
pub fn around(b: Frame, unit: f64) -> Frame {
    let a = AROUND * unit;
    Frame::new((b.x - a).round(), (b.y - a).round(), (b.w + 2.0 * a).round(), (b.h + 2.0 * a).round())
}

/// Its buttons' window: over it, or under it at the top of a display.
pub fn tools_at(b: Frame, unit: f64, s: &Screen) -> Frame {
    let (w, h) = (TOOLS.0 * unit, TOOLS.1 * unit);
    let pad = 8.0 * unit;
    let above = b.y - h - 6.0 * unit;
    let y = if above < s.frame.y + 4.0 * unit { b.y + b.h + 6.0 * unit } else { above };
    let x = (b.x + (b.w - w) / 2.0).clamp(s.frame.x + pad, (s.frame.x + s.frame.w - w - pad).max(s.frame.x));
    Frame::new((x - pad).round(), (y - pad).round(), w + 2.0 * pad, h + 2.0 * pad)
}

/// Where it is in a corner of what's lit.
pub fn in_corner(c: Corner, lit: &Frame, side: f64, unit: f64) -> Frame {
    let g = GAP * unit;
    let (l, r) = (lit.x + g, lit.x + lit.w - g - side);
    let (t, b) = (lit.y + g, lit.y + lit.h - g - side);
    let (x, y) = match c {
        Corner::TopLeft => (l, t),
        Corner::TopRight => (r, t),
        Corner::BottomLeft => (l, b),
        Corner::BottomRight => (r, b),
    };
    Frame::new(x, y, side, side)
}

impl Quick {
    /// Where the camera's bubble is on the desktop now, and the units there.
    pub fn bubble_frame(&self) -> Option<(Frame, f64)> {
        self.camera()?;
        let lit = self.lit.now()?;
        let unit = self.desk.screens.get(self.lit.screen())?.unit;
        let k = self.kept.bubble;
        let short = lit.w.min(lit.h);
        let side = k.size.clamp(LEAST, MOST) * short;
        let to = match k.corner {
            Some(c) => in_corner(c, &lit, side, unit),
            None => {
                let x = lit.x + k.middle.0 * lit.w - side / 2.0;
                let y = lit.y + k.middle.1 * lit.h - side / 2.0;
                let x = x.clamp(lit.x, (lit.x + lit.w - side).max(lit.x));
                Frame::new(x, y.clamp(lit.y, (lit.y + lit.h - side).max(lit.y)), side, side)
            }
        };
        let now = Instant::now();
        Some(match &self.slide {
            Some((from, along)) if along.moving(now) => {
                let t = along.value(now) as f64;
                let (x, y) = (from.0 + (to.x - from.0) * t, from.1 + (to.y - from.1) * t);
                (Frame::new(x, y, side, side), unit)
            }
            _ => (to, unit),
        })
    }

    /// The camera's place as the recording keeps it: shares of the picture.
    pub(super) fn recorded_bubble(&self) -> Option<quick_take::Bubble> {
        let (b, _) = self.bubble_frame()?;
        let (lit, _) = self.lit.target()?;
        // (its white edge, in the camera's own pixels)
        let camera = self.eye.as_ref().and_then(|e| e.latest()).map_or(1080, |t| t.size.0.min(t.size.1));
        let unit = self.desk.screens.get(self.lit.screen()).map_or(1.0, |s| s.unit);
        let border = (3.0 * unit / b.w * camera as f64) as f32;
        let kind = if self.kept.bubble.round { ShapeKind::Circle } else { ShapeKind::Rounded };
        let shape = Shape { radius: (ROUNDED * 2.0) as f32, border, ..Shape::new(kind) };
        Some(quick_take::Bubble {
            middle: (((b.x + b.w / 2.0 - lit.x) / lit.w) as f32, ((b.y + b.h / 2.0 - lit.y) / lit.h) as f32),
            size: (b.h / lit.w.min(lit.h)) as f32,
            aspect: 1.0,
            shape: Some(shape),
            mirror: true,
        })
    }

    /// How many pixels across the camera's picture is made for the bubble.
    pub(super) fn face_pixels(&self) -> u32 {
        let scale = self.desk.screens.get(self.lit.screen()).map_or(2.0, |s| s.pixels.max(s.unit));
        let side = self.bubble_frame().map_or(200.0, |(b, _)| b.w);
        // (in steps, so it isn't a new size at every step of a drag)
        let px = if cfg!(windows) { side } else { side * scale };
        ((px / 64.0).ceil() as u32 * 64).clamp(64, 1024)
    }

    pub fn set_round(&mut self, round: bool, cx: &mut Context<Self>) {
        self.kept.bubble.round = round;
        self.redraw(&[Piece::Bubble, Piece::Tools], cx);
    }

    /// The pointer came onto the bubble or its buttons, or left them.
    pub fn bubble_hover(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            if !std::mem::replace(&mut self.bubble_hot, true) {
                self.redraw(&[Piece::Bubble], cx);
                self.sync(cx);
            }
            self.hover_ends = None;
            return;
        }
        // (from one to the other there's a gap to cross)
        let at = Instant::now();
        self.hover_ends = Some(at);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(220)).await;
            let _ = this.update(cx, |q, cx| {
                if q.hover_ends == Some(at) && q.grabbing().is_none() {
                    q.hover_ends = None;
                    q.bubble_hot = false;
                    q.redraw(&[Piece::Bubble], cx);
                    q.sync(cx);
                }
            });
        })
        .detach();
    }
}

pub struct Bubble {
    quick: Entity<Quick>,
}

impl Bubble {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Bubble {
        surfaces::follow(&quick, Piece::Bubble, cx);
        Bubble { quick }
    }
}

impl Render for Bubble {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Bubble);
        let q = self.quick.read(cx);
        let Some((b, unit)) = q.bubble_frame() else { return look::piece(cx) };
        let side = (b.w / unit) as f32;
        let round = if q.kept.bubble.round { side / 2. } else { side * ROUNDED as f32 };
        let picking = q.phase == Phase::Bar;
        let hot = picking && q.bubble_hot;
        let a = AROUND as f32;
        let quick = self.quick.clone();
        let sizing = self.quick.clone();
        // the handle: on the edge, down and to the right
        let reach = if q.kept.bubble.round { side * 0.854 } else { side * 0.965 };
        let face = div()
            .id("quick-face")
            .absolute()
            .left(px(a))
            .top(px(a))
            .size(px(side))
            .rounded(px(round))
            .bg(rgb(0x2A2530))
            .shadow(look::small_shadow())
            .children(q.face.as_ref().map(|(_, picture)| {
                img(ImageSource::Render(picture.clone()))
                    .absolute()
                    .inset_0()
                    .size_full()
                    .rounded(px(round))
                    .object_fit(ObjectFit::Cover)
            }))
            .child(div().absolute().inset_0().rounded(px(round)).border(px(3.)).border_color(look::white()))
            .when(picking, |d| {
                let holding = matches!(q.grabbing(), Some(Grab::Bubble { .. }));
                d.cursor(if holding { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                    .on_hover({
                        let quick = quick.clone();
                        move |on, _, cx| quick.update(cx, |q, cx| q.bubble_hover(*on, cx))
                    })
                    .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                        cx.stop_propagation();
                        quick.update(cx, |q, cx| {
                            let p = q.point(e.position);
                            if let Some((b, _)) = q.bubble_frame() {
                                q.grab_bubble(Grab::Bubble { by: (p.0 - b.x, p.1 - b.y) });
                                q.redraw(&[Piece::Bubble], cx);
                            }
                        });
                    })
            });
        let follow = self.quick.clone();
        look::piece(cx)
            .child(face)
            .when(hot, |d| {
                d.child(
                    div()
                        .id("quick-face-size")
                        .absolute()
                        .left(px(a + reach - 10.))
                        .top(px(a + reach - 10.))
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::ResizeUpLeftDownRight)
                        .child(
                            div()
                                .size(px(13.))
                                .rounded_full()
                                .bg(look::white())
                                .border_1()
                                .border_color(rgba(0x00000088)),
                        )
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            sizing.update(cx, |q, cx| {
                                if let Some((b, _)) = q.bubble_frame() {
                                    q.grab_bubble(Grab::BubbleSize { corner: (b.x, b.y) });
                                    q.sync(cx);
                                }
                            });
                        }),
                )
            })
            // (a drag goes on wherever the pointer is)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let q = follow.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && q.read(cx).grabbing().is_some_and(is_bubble) {
                                let at = e.position;
                                q.update(cx, |q, cx| {
                                    let p = q.point(at);
                                    q.pointer_moved(p, cx)
                                });
                            }
                        });
                        let q = follow.clone();
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.button == MouseButton::Left
                                && q.read(cx).grabbing().is_some_and(is_bubble)
                            {
                                q.update(cx, |q, cx| q.release(cx));
                            }
                        });
                    },
                )
                .absolute(),
            )
    }
}

fn is_bubble(g: Grab) -> bool {
    matches!(g, Grab::Bubble { .. } | Grab::BubbleSize { .. })
}

/// The bubble's buttons: round, rounded, off.
pub struct Tools {
    quick: Entity<Quick>,
}

impl Tools {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Tools {
        surfaces::follow(&quick, Piece::Tools, cx);
        Tools { quick }
    }

    fn button(
        &self,
        id: &'static str,
        icon: &str,
        on: bool,
        f: impl Fn(&mut Quick, &mut Context<Quick>) + 'static,
    ) -> Stateful<Div> {
        let quick = self.quick.clone();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(28.))
            .h(px(26.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(on, |d| d.bg(look::chosen()))
            .hover(|s| s.bg(look::hot()))
            .child(look::icon(icon, 15., if on { look::text() } else { look::text_quiet() }))
            .on_click(move |_, _, cx| quick.update(cx, |q, cx| f(q, cx)))
    }
}

impl Render for Tools {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Tools);
        let round = self.quick.read(cx).kept.bubble.round;
        let quick = self.quick.clone();
        look::piece(cx).p(px(8.)).child(
            div()
                .id("quick-face-tools")
                .flex()
                .size_full()
                .items_center()
                .justify_between()
                .p(px(3.))
                .rounded(px(9.))
                .bg(look::bar())
                .border_1()
                .border_color(look::line())
                .shadow(look::small_shadow())
                .on_hover(move |on, _, cx| quick.update(cx, |q, cx| q.bubble_hover(*on, cx)))
                .child(self.button("quick-face-round", "circle", round, |q, cx| q.set_round(true, cx)))
                .child(self.button("quick-face-rounded", "squircle", !round, |q, cx| q.set_round(false, cx)))
                .child(self.button("quick-face-off", "x", false, |q, cx| q.pick_camera(None, cx))),
        )
    }
}
