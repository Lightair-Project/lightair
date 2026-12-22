//! The dimming over a display: what isn't chosen is darker, what's chosen is lit with a white edge,
//! an area with its handles and size. It takes the pointer, so nothing under it is clicked.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_platform::overlay::Frame;

use super::kept::Kind;
use super::surfaces::{self, Piece};
use super::{Phase, Quick, look, pick};

/// The corners of a lit window, as the system rounds its own.
const ROUND: f32 = if cfg!(target_os = "macos") { 16. } else { 8. };

pub struct Shade {
    quick: Entity<Quick>,
    /// Its display.
    screen: usize,
}

impl Shade {
    pub fn new(quick: Entity<Quick>, screen: u8, cx: &mut Context<Self>) -> Shade {
        surfaces::follow(&quick, Piece::Shade(screen), cx);
        Shade { quick, screen: screen as usize }
    }
}

/// A rectangle with round corners as a path, added to `p`.
fn rounded(p: &mut PathBuilder, b: Bounds<Pixels>, r: Pixels) {
    let (l, t, right, bottom) = (b.left(), b.top(), b.right(), b.bottom());
    p.move_to(point(l + r, t));
    p.line_to(point(right - r, t));
    p.curve_to(point(right, t + r), point(right, t));
    p.line_to(point(right, bottom - r));
    p.curve_to(point(right - r, bottom), point(right, bottom));
    p.line_to(point(l + r, bottom));
    p.curve_to(point(l, bottom - r), point(l, bottom));
    p.line_to(point(l, t + r));
    p.curve_to(point(l + r, t), point(l, t));
    p.close();
}

impl Render for Shade {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Shade(0));
        let q = self.quick.read(cx);
        let Some(s) = q.desk.screens.get(self.screen).cloned() else { return look::piece(cx) };
        let kind = q.kind();
        // (a question is over everything: nothing is lit behind it)
        let asking = q.ask.is_some();
        let lit = q.lit.now().filter(|f| !asking && f.overlaps(&s.frame));
        let picking = q.phase == Phase::Bar && !asking;
        let round = match kind {
            Kind::Window if q.desk.made.is_some() => 9.,
            Kind::Window => ROUND,
            _ => 0.,
        };
        let here = |f: &Frame| {
            let at = |v: f64| px((v / s.unit) as f32);
            Bounds { origin: point(at(f.x - s.frame.x), at(f.y - s.frame.y)), size: size(at(f.w), at(f.h)) }
        };
        let hole = lit.as_ref().map(&here);
        // a whole display: nothing on it is dim
        let whole = kind == Kind::Display && lit == Some(s.frame);

        let mut out = look::piece(cx).overflow_hidden();
        if !whole {
            out = out.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let Some(hole) = hole else {
                            return window.paint_quad(fill(bounds, look::dim(!asking)));
                        };
                        let hole = Bounds { origin: bounds.origin + hole.origin, size: hole.size };
                        let mut p = PathBuilder::fill();
                        rounded(&mut p, bounds, px(0.));
                        // (a hair wider than what's lit, under its edge, so no line shows between them)
                        let under = px(if round > 0. { 1. } else { 0. });
                        rounded(&mut p, hole.dilate(under), px(round) + under);
                        if let Ok(p) = p.build() {
                            window.paint_path(p, look::dim(true));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        // (while it counts down only the dimming stays)
        if let Some(b) = hole.filter(|_| picking) {
            let edge = if kind == Kind::Area { 2. } else { 3. };
            // around a window and an area, just inside a display
            let by = if whole { 0. } else { edge };
            let ring = div()
                .absolute()
                .left(b.left() - px(by))
                .top(b.top() - px(by))
                .w(b.size.width + px(2. * by))
                .h(b.size.height + px(2. * by))
                .border(px(edge))
                .border_color(look::white());
            out = out.child(match kind {
                Kind::Display => ring.rounded(px(if whole { 10. } else { 0. })),
                Kind::Window => ring.rounded(px(round + by)),
                Kind::Area => ring,
            });
            if kind == Kind::Area {
                let f = lit.unwrap_or_default();
                for h in pick::HANDLES {
                    let (x, y) = pick::handle_at(&f, h);
                    let at = here(&Frame::new(x, y, 0., 0.)).origin;
                    out = out.child(
                        div()
                            .absolute()
                            .left(at.x - px(6.))
                            .top(at.y - px(6.))
                            .size(px(12.))
                            .rounded_full()
                            .bg(look::white())
                            .border_1()
                            .border_color(rgba(0x00000066)),
                    );
                }
                if let Some((w, h)) = q.area_size() {
                    // in its bottom right corner (the left one with the camera in the right), or under it
                    // when it's too small for that
                    let inside = b.size.width > px(150.) && b.size.height > px(80.);
                    let across = px((s.frame.w / s.unit) as f32);
                    let corner =
                        Frame::new(f.x + f.w - 130. * s.unit, f.y + f.h - 48. * s.unit, 130. * s.unit, 48. * s.unit);
                    let taken = q.bubble_frame().is_some_and(|(c, _)| c.overlaps(&corner)) && q.face.is_some();
                    let edge = px(if inside { 16. } else { 0. });
                    let chip = div()
                        .absolute()
                        .map(|d| if taken { d.left(b.left() + edge) } else { d.right(across - b.right() + edge) })
                        .top(if inside { b.bottom() - px(40.) } else { b.bottom() + px(12.) })
                        .flex()
                        .items_center()
                        .h(px(28.))
                        .px(px(11.))
                        .rounded(px(8.))
                        .bg(rgba(0x141416EB))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .child(format!("{w} × {h}"));
                    out = out.child(chip);
                }
            }
        }

        let cursor = match (kind, q.grabbing()) {
            _ if !picking => CursorStyle::Arrow,
            (Kind::Area, Some(pick::Grab::Area { .. })) => CursorStyle::ClosedHand,
            (Kind::Area, Some(pick::Grab::Edge { sides, .. })) => sized(sides),
            (Kind::Area, _) => q.area.map_or(CursorStyle::Crosshair, |(_, f)| {
                let p = q.desk.pointer();
                match q.edge_at(&f, p) {
                    Some(sides) => sized(sides),
                    None if f.contains(p.0, p.1) => CursorStyle::OpenHand,
                    None => CursorStyle::Crosshair,
                }
            }),
            _ => CursorStyle::Arrow,
        };
        let quick = self.quick.clone();
        let over = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.set_cursor_style(cursor, &hitbox);
                let q = quick.clone();
                let h = hitbox.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let held = q.read(cx).grabbing().is_some_and(area_grab);
                    if held || (h.is_hovered(window) && q.read(cx).grabbing().is_none()) {
                        let at = e.position;
                        q.update(cx, |q, cx| {
                            let p = q.point(at);
                            q.pointer_moved(p, cx)
                        });
                    }
                });
                let q = quick.clone();
                let h = hitbox.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left && h.is_hovered(window) {
                        let at = e.position;
                        q.update(cx, |q, cx| {
                            let p = q.point(at);
                            q.press(p, cx)
                        });
                    }
                });
                let q = quick.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && e.button == MouseButton::Left
                        && q.read(cx).grabbing().is_some_and(area_grab)
                    {
                        q.update(cx, |q, cx| q.release(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        out.child(over)
    }
}

/// The area is being moved, not the camera.
fn area_grab(g: pick::Grab) -> bool {
    !matches!(g, pick::Grab::Bubble { .. } | pick::Grab::BubbleSize { .. })
}

fn sized(sides: (i8, i8)) -> CursorStyle {
    match sides {
        (0, _) => CursorStyle::ResizeUpDown,
        (_, 0) => CursorStyle::ResizeLeftRight,
        (h, v) if h == v => CursorStyle::ResizeUpLeftDownRight,
        _ => CursorStyle::ResizeUpRightDownLeft,
    }
}
