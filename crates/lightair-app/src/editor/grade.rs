//! Colour grading in the inspector's Adjust tab (docs/plans/editor-parity.md, D8): three colour
//! wheels (lift for the shadows, gamma for the midtones, gain for the highlights, offset for the
//! whole picture), each a puck
//! dragged towards a colour and a master; then curves (master, red, green, blue) through points
//! put on with a click, dragged, and taken off with a double-click. The wheels are keyable
//! (`grade.<wheel>.<r|g|b|master>`); a drag is one undo step.

mod detail_fx;
pub(super) use detail_fx::apply_detail_fx;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::grade::{Curves, Grade};
use lightair_render::sequence::Clip;

use super::EditSession;
use super::kit::{prop_value, set_prop};
use super::looks::label;
use crate::ui::{self, tok};

/// The wheels: their property name and what they're called.
const WHEELS: [(&str, &str); 4] = [("lift", "Lift"), ("gamma", "Gamma"), ("gain", "Gain"), ("offset", "Offset")];

/// The basic values below the wheels (all keyable).
const BASIC_KEYS: [&str; 3] = ["grade.temperature", "grade.tint", "grade.contrast"];

/// Every wheel's keyable values (the section's ◇ keys them all).
const GRADE_KEYS: [&str; 19] = [
    "grade.offset.r",
    "grade.offset.g",
    "grade.offset.b",
    "grade.offset.master",
    "grade.temperature",
    "grade.tint",
    "grade.contrast",
    "grade.lift.r",
    "grade.lift.g",
    "grade.lift.b",
    "grade.lift.master",
    "grade.gamma.r",
    "grade.gamma.g",
    "grade.gamma.b",
    "grade.gamma.master",
    "grade.gain.r",
    "grade.gain.g",
    "grade.gain.b",
    "grade.gain.master",
];

/// A wheel's size (points).
const WHEEL: f32 = 62.0;

/// How far the puck at the rim pushes towards its colour.
const PUSH: f32 = 0.6;

/// Where red, green and blue sit on a wheel (degrees, anticlockwise from the right), a third of
/// a turn apart as on a vectorscope.
const ANGLES: [f32; 3] = [105.0, 225.0, 345.0];

/// The curves' channels: what they're called, and the colour each is drawn in.
const CHANNELS: [(&str, u32); 4] = [("Master", 0xE5E7EB), ("Red", 0xF87171), ("Green", 0x4ADE80), ("Blue", 0x60A5FA)];

/// A wheel's puck being dragged.
pub(super) struct WheelDrag {
    clip: Id,
    wheel: &'static str,
    from: Point<Pixels>,
    start: [f32; 3],
}

/// A curve's point being dragged (its place in the channel's points).
pub(super) struct CurveDrag {
    clip: Id,
    index: usize,
}

/// The grading controls' state.
#[derive(Default)]
pub(super) struct GradeUi {
    pub(super) wheel_drag: Option<WheelDrag>,
    pub(super) curve_drag: Option<CurveDrag>,
    /// The curve shown: 0 master, 1 red, 2 green, 3 blue.
    pub(super) channel: usize,
    /// Where the curve was last drawn (window coordinates), for the pointer.
    pub(super) curve_box: Rc<Cell<Bounds<Pixels>>>,
}

fn channel(curves: &Curves, ch: usize) -> &Vec<(f32, f32)> {
    match ch {
        1 => &curves.red,
        2 => &curves.green,
        3 => &curves.blue,
        _ => &curves.master,
    }
}

fn channel_mut(curves: &mut Curves, ch: usize) -> &mut Vec<(f32, f32)> {
    match ch {
        1 => &mut curves.red,
        2 => &mut curves.green,
        3 => &mut curves.blue,
        _ => &mut curves.master,
    }
}

/// A channel's points as drawn and grabbed: black and white included where the curve has none
/// there (it runs from them).
fn shown_points(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0));
    if p.first().is_none_or(|f| f.0 > 1e-4) {
        p.insert(0, (0.0, 0.0));
    }
    if p.last().is_none_or(|l| l.0 < 1.0 - 1e-4) {
        p.push((1.0, 1.0));
    }
    p
}

/// A channel's curve, 256 steps of 0..1.
fn curve_steps(points: &[(f32, f32)], ch: usize) -> Vec<f32> {
    let mut only = Curves::default();
    *channel_mut(&mut only, ch) = points.to_vec();
    match lightair_render::grade::table(&only) {
        // the master is in every channel; a colour's own in its place
        Some(t) => (0..256).map(|i| t.rgba[i * 4 + ch.saturating_sub(1)] as f32 / 255.0).collect(),
        None => (0..256).map(|i| i as f32 / 255.0).collect(),
    }
}

/// A wheel's colour push as a puck's place (x right, y up; 1 at the rim).
fn puck_of(rgb: [f32; 3]) -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    for (v, a) in rgb.iter().zip(ANGLES) {
        x += v * a.to_radians().cos();
        y += v * a.to_radians().sin();
    }
    (x / PUSH, y / PUSH)
}

impl EditSession {
    /// Add Adjustment Layer: over everything at the playhead (between the in and out marks, when
    /// they're set), on top; picked, its Adjust tab shown.
    pub(super) fn add_adjustment_layer(&mut self, cx: &mut Context<Self>) {
        let (start, len) = match (self.mark_in(), self.mark_out()) {
            (a, Some(b)) => (a.unwrap_or(0), b.saturating_sub(a.unwrap_or(0))),
            _ => (self.playhead, 5_000),
        };
        let mut placed = None;
        self.change(|s| placed = Some(s.place_adjustment(start, len.max(100))), cx);
        self.pick_only(placed);
        self.tab = super::InspectorTab::Filter;
        cx.notify();
    }

    /// The grade: wheels, their masters, the curves.
    pub(super) fn grade_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        use std::rc::Rc;
        let cid = c.id;
        let mut wheels = div().flex().justify_between().gap_1();
        for (n, (w, name)) in WHEELS.iter().enumerate() {
            wheels = wheels.child(self.wheel(c, n, w, name, cx));
        }
        let sign = Rc::new(|v: f32| format!("{:+.0}", v * 100.0));
        let graded =
            c.grade.as_ref().is_some_and(|g| !g.is_none()) || GRADE_KEYS.iter().any(|k| c.anim.contains_key(*k));
        let graded_body = body.child(self.keyed_title_hint(
            c,
            "COLOUR WHEELS",
            &GRADE_KEYS,
            Some("Drag a wheel's centre towards a colour; double-click it to centre it. Lift moves the shadows, Gamma the midtones, Gain the highlights, and Offset the whole picture. On the curve, click to add a point, drag it, double-click it to take it off."),
            cx,
        ))
            .child(wheels)
            .child(self.keyed(c, "grade.lift.master", "Shadows", sign.clone(), 0.02, (-1.0, 1.0), cx))
            .child(self.keyed(c, "grade.gamma.master", "Midtones", sign.clone(), 0.02, (-0.9, 1.0), cx))
            .child(self.keyed(c, "grade.gain.master", "Highlights", sign.clone(), 0.02, (-1.0, 1.0), cx))
            .child(self.keyed_title_hint(c, "BASIC", &BASIC_KEYS, Some("Temperature: cooler to the left, warmer to the right. Tint: towards green or magenta; fixes a cast temperature can't. Contrast: darks darker, lights lighter around middle grey."), cx))
            .child(
                self.keyed(c, "grade.temperature", "Temperature", sign.clone(), 0.02, (-1.0, 1.0), cx)
            )
            .child(
                self.keyed(c, "grade.tint", "Tint", sign.clone(), 0.02, (-1.0, 1.0), cx)
            )
            .child(
                self.keyed(c, "grade.contrast", "Contrast", sign, 0.02, (-1.0, 1.0), cx)
            )
            .child(self.curves(c, cx))
            .when(graded, |d| {
                d.child(
                    Button::new("ed-grade-reset")
                        .label("Reset grade")
                        .icon(ui::icon("rotate-ccw"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(
                                |s| {
                                    if let Some(c) = s.clip_mut(cid) {
                                        c.grade = None;
                                        for k in GRADE_KEYS {
                                            c.anim.remove(k);
                                        }
                                    }
                                },
                                cx,
                            )
                        })),
                )
            })
            // a puck or a point dragged: it follows the pointer anywhere over the inspector
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.grade_move(ev.position, ev.modifiers.shift, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.grade_end(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.grade_end(cx)));
        // the LUT after the grade, then sharpen and denoise
        let body = self.lut_section(c, graded_body, cx);
        let body = self.sharpen_section(c, body, cx);
        self.denoise_section(c, body, cx)
    }

    /// One wheel: the colour circle, its puck, its name and its push in numbers.
    fn wheel(&self, c: &Clip, n: usize, w: &'static str, name: &'static str, cx: &mut Context<Self>) -> Div {
        let t = self.playhead;
        let cid = c.id;
        let push = ["r", "g", "b"].map(|k| prop_value(c, &format!("grade.{w}.{k}"), t));
        let (px_, py_) = puck_of(push);
        let len = (px_ * px_ + py_ * py_).sqrt();
        let (px_, py_) = if len > 1.0 { (px_ / len, py_ / len) } else { (px_, py_) };
        let moved = push.iter().any(|v| v.abs() > 0.0005);
        let circle = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let r = f32::from(b.size.width).min(f32::from(b.size.height)) / 2.0;
                let (cx_, cy_) = (f32::from(b.origin.x) + r, f32::from(b.origin.y) + r);
                let at = |a: f32, d: f32| point(px(cx_ + a.to_radians().cos() * d), px(cy_ - a.to_radians().sin() * d));
                // the hues round the rim (red at its angle)
                let steps = 60;
                for i in 0..steps {
                    let (a0, a1) = (i as f32 * 360.0 / steps as f32, (i + 1) as f32 * 360.0 / steps as f32 + 0.5);
                    let hue = ((a0 - ANGLES[0]).rem_euclid(360.0)) / 360.0;
                    let mut p = gpui_kit::PathBuilder::fill();
                    p.add_polygon(&[at(0.0, 0.0), at(a0, r), at(a1, r)], true);
                    if let Ok(p) = p.build() {
                        window.paint_path(p, hsla(hue, 0.55, 0.42, 1.0));
                    }
                }
                // a grey middle: no push there
                let disc: Vec<Point<Pixels>> = (0..40).map(|i| at(i as f32 * 9.0, r * 0.62)).collect();
                let mut p = gpui_kit::PathBuilder::fill();
                p.add_polygon(&disc, true);
                if let Ok(p) = p.build() {
                    let grey = if crate::ui::is_light() { 0.95 } else { 0.14 };
                    window.paint_path(p, hsla(0.0, 0.0, grey, 0.72));
                }
                // the crosshair
                window.paint_quad(fill(
                    Bounds::new(point(px(cx_ - r * 0.62), px(cy_)), size(px(r * 1.24), px(1.))),
                    tok::wash_strong(),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(cx_), px(cy_ - r * 0.62)), size(px(1.), px(r * 1.24))),
                    tok::wash_strong(),
                ));
                // the puck
                let (x, y) = (cx_ + px_ * r * 0.92, cy_ - py_ * r * 0.92);
                window.paint_quad(
                    fill(Bounds::new(point(px(x - 6.), px(y - 6.)), size(px(12.), px(12.))), rgb(0xFFFFFF))
                        .corner_radii(px(6.)),
                );
                window.paint_quad(
                    fill(Bounds::new(point(px(x - 3.5), px(y - 3.5)), size(px(7.), px(7.))), rgb(0x111111))
                        .corner_radii(px(3.5)),
                );
            },
        )
        .size_full();
        let numbers = div().flex().gap_1().font_family(crate::ui::MONO).text_size(px(9.5)).children(
            push.iter().zip(CHANNELS[1..].iter()).map(|(v, (_, col))| {
                div()
                    .text_color(if moved { rgb(*col).into() } else { tok::text_tertiary() })
                    .child(format!("{:+.0}", v * 100.0))
            }),
        );
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id(("ed-wheel", n))
                    .size(px(WHEEL))
                    .rounded_full()
                    .cursor(CursorStyle::Crosshair)
                    .child(circle)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let t = this.playhead;
                            // a double-click: no push
                            if ev.click_count == 2 {
                                this.change(
                                    |s| {
                                        if let Some(c) = s.clip_mut(cid) {
                                            for k in ["r", "g", "b"] {
                                                set_prop(c, &format!("grade.{w}.{k}"), t, 0.0);
                                            }
                                        }
                                    },
                                    cx,
                                );
                                return;
                            }
                            crate::number_field::Host::begin_gesture(this, cx);
                            this.grade_ui.wheel_drag =
                                Some(WheelDrag { clip: cid, wheel: w, from: ev.position, start: push });
                        }),
                    ),
            )
            .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child(name))
            .child(numbers)
    }

    /// The curves: which channel, the curve drawn with its points, a reset.
    fn curves(&self, c: &Clip, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let ch = self.grade_ui.channel;
        let curves = c.grade.as_ref().map(|g| g.curves.clone()).unwrap_or_default();
        let own = channel(&curves, ch).clone();
        let shown = shown_points(&own);
        // the others faintly, the one shown bright
        let lines: Vec<(Vec<f32>, u32, bool)> = (0..4)
            .filter(|k| *k == ch || !channel(&curves, *k).is_empty())
            .map(|k| (curve_steps(channel(&curves, k), k), CHANNELS[k].1, k == ch))
            .collect();
        let colour = CHANNELS[ch].1;
        let bx = self.grade_ui.curve_box.clone();
        let drawn = canvas(
            move |b, _, _| bx.set(b),
            move |b, _, window, _| {
                let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                let at = |x: f32, y: f32| point(px(x0 + x * w), px(y0 + (1.0 - y) * h));
                for q in [0.25, 0.5, 0.75] {
                    window.paint_quad(fill(
                        Bounds::new(point(px(x0 + q * w), px(y0)), size(px(1.), px(h))),
                        tok::wash(),
                    ));
                    window.paint_quad(fill(
                        Bounds::new(point(px(x0), px(y0 + q * h)), size(px(w), px(1.))),
                        tok::wash(),
                    ));
                }
                let mut diag = gpui_kit::PathBuilder::stroke(px(1.));
                diag.move_to(at(0.0, 0.0));
                diag.line_to(at(1.0, 1.0));
                if let Ok(p) = diag.build() {
                    window.paint_path(p, tok::wash_strong());
                }
                for (steps, col, bright) in &lines {
                    let mut p = gpui_kit::PathBuilder::stroke(px(if *bright { 2. } else { 1. }));
                    p.move_to(at(0.0, steps[0]));
                    for (i, v) in steps.iter().enumerate().skip(1) {
                        p.line_to(at(i as f32 / 255.0, *v));
                    }
                    if let Ok(p) = p.build() {
                        let c: Hsla = rgb(*col).into();
                        window.paint_path(p, if *bright { c } else { c.opacity(0.35) });
                    }
                }
                for (x, y) in &shown {
                    let c = at(*x, *y);
                    window.paint_quad(
                        fill(Bounds::new(point(c.x - px(5.), c.y - px(5.)), size(px(10.), px(10.))), rgb(colour))
                            .corner_radii(px(5.)),
                    );
                    window.paint_quad(
                        fill(Bounds::new(point(c.x - px(3.), c.y - px(3.)), size(px(6.), px(6.))), rgb(0x111111))
                            .corner_radii(px(3.)),
                    );
                }
            },
        )
        .size_full();
        let options: [(&'static str, usize); 4] = [("Master", 0), ("Red", 1), ("Green", 2), ("Blue", 3)];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().items_end().child(label("CURVES").flex_1()).when(!own.is_empty(), |d| {
                d.child(
                    ui::icon_button("ed-curve-reset", "rotate-ccw", tok::text_secondary())
                        .tooltip(ui::tip("Straighten this curve"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change(
                                |s| {
                                    if let Some(c) = s.clip_mut(cid) {
                                        let g = c.grade.get_or_insert_with(Grade::default);
                                        channel_mut(&mut g.curves, ch).clear();
                                        if g.is_none() {
                                            c.grade = None;
                                        }
                                    }
                                },
                                cx,
                            )
                        })),
                )
            }))
            .child(self.chips(
                "ed-curve-ch",
                &options,
                ch,
                |this, v, cx| {
                    this.grade_ui.channel = v;
                    cx.notify();
                },
                cx,
            ))
            .child(
                div()
                    .id("ed-curve-box")
                    .w_full()
                    .h(px(190.))
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .p(px(6.))
                    .cursor(CursorStyle::Crosshair)
                    .child(drawn)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.curve_down(cid, ev.position, ev.click_count, cx);
                        }),
                    ),
            )
    }

    /// A point grabbed, put on, or (double-click) taken off.
    fn curve_down(&mut self, cid: Id, pos: Point<Pixels>, clicks: usize, cx: &mut Context<Self>) {
        let ch = self.grade_ui.channel;
        let b = self.grade_ui.curve_box.get();
        let (w, h) = (f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0));
        let fx = ((f32::from(pos.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
        let fy = (1.0 - (f32::from(pos.y) - f32::from(b.origin.y)) / h).clamp(0.0, 1.0);
        let Some(c) = self.seq().and_then(|s| s.clip(cid)) else { return };
        let curves = c.grade.as_ref().map(|g| g.curves.clone()).unwrap_or_default();
        let mut pts = shown_points(channel(&curves, ch));
        // the nearest point, if the pointer's on it
        let near = pts
            .iter()
            .enumerate()
            .map(|(i, (x, y))| (i, ((x - fx) * w).hypot((y - fy) * h)))
            .filter(|(_, d)| *d < 9.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        let index = match (near, clicks) {
            (Some(i), 2) => {
                // off (black and white go back to where they were)
                pts.remove(i);
                let pts = pts.clone();
                self.change(|s| set_points(s.clip_mut(cid), ch, pts, true), cx);
                return;
            }
            (Some(i), _) => i,
            (None, _) => {
                let i = pts.partition_point(|p| p.0 < fx);
                pts.insert(i, (fx, fy));
                i
            }
        };
        crate::number_field::Host::begin_gesture(self, cx);
        let keep = pts.clone();
        self.change(|s| set_points(s.clip_mut(cid), ch, keep, false), cx);
        self.grade_ui.curve_drag = Some(CurveDrag { clip: cid, index });
    }

    /// The pointer moved with a puck or a point held (⇧: a puck moves a quarter as far).
    fn grade_move(&mut self, pos: Point<Pixels>, fine: bool, cx: &mut Context<Self>) {
        let t = self.playhead;
        if let Some(d) = &self.grade_ui.wheel_drag {
            let k = if fine { 0.25 } else { 1.0 } * (2.0 / 3.0) * PUSH / (WHEEL / 2.0);
            let (dx, dy) = (f32::from(pos.x - d.from.x) * k, -f32::from(pos.y - d.from.y) * k);
            let v: Vec<f32> = d
                .start
                .iter()
                .zip(ANGLES)
                .map(|(s, a)| (s + dx * a.to_radians().cos() + dy * a.to_radians().sin()).clamp(-1.0, 1.0))
                .collect();
            let (clip, w) = (d.clip, d.wheel);
            self.change(
                |s| {
                    if let Some(c) = s.clip_mut(clip) {
                        for (k, v) in ["r", "g", "b"].iter().zip(&v) {
                            set_prop(c, &format!("grade.{w}.{k}"), t, *v);
                        }
                    }
                },
                cx,
            );
            return;
        }
        let Some(d) = &self.grade_ui.curve_drag else { return };
        let (clip, index, ch) = (d.clip, d.index, self.grade_ui.channel);
        let b = self.grade_ui.curve_box.get();
        let (w, h) = (f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0));
        let fy = (1.0 - (f32::from(pos.y) - f32::from(b.origin.y)) / h).clamp(0.0, 1.0);
        let fx = ((f32::from(pos.x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0);
        let Some(c) = self.seq().and_then(|s| s.clip(clip)) else { return };
        let mut pts = c.grade.as_ref().map(|g| channel(&g.curves, ch).clone()).unwrap_or_default();
        pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(p) = pts.get(index).copied() else { return };
        // between its neighbours; black's and white's ends stay at their edge
        let lo = if index == 0 { 0.0 } else { pts[index - 1].0 + 0.01 };
        let hi = pts.get(index + 1).map_or(1.0, |n| n.0 - 0.01);
        let x = if p.0 <= 1e-4 {
            0.0
        } else if p.0 >= 1.0 - 1e-4 {
            1.0
        } else {
            fx.clamp(lo, hi.max(lo))
        };
        pts[index] = (x, fy);
        self.change(|s| set_points(s.clip_mut(clip), ch, pts, false), cx);
    }

    fn grade_end(&mut self, cx: &mut Context<Self>) {
        let curve = self.grade_ui.curve_drag.take();
        let held = self.grade_ui.wheel_drag.take().is_some() | curve.is_some();
        // a curve let go: left straight, it's no curve
        if let Some(d) = curve {
            let ch = self.grade_ui.channel;
            let pts = self
                .seq()
                .and_then(|s| s.clip(d.clip))
                .and_then(|c| c.grade.as_ref())
                .map(|g| channel(&g.curves, ch).clone());
            if let Some(pts) = pts {
                self.change(|s| set_points(s.clip_mut(d.clip), ch, pts, true), cx);
            }
        }
        if held {
            crate::number_field::Host::end_gesture(self, cx);
            cx.notify();
        }
    }
}

/// A channel's points set, in order; `tidy`: a straight curve (black and white where they
/// were, nothing between) left as none.
fn set_points(c: Option<&mut Clip>, ch: usize, mut pts: Vec<(f32, f32)>, tidy: bool) {
    let Some(c) = c else { return };
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    if tidy && pts.len() == 2 && pts[0] == (0.0, 0.0) && pts[1] == (1.0, 1.0) {
        pts.clear();
    }
    let g = c.grade.get_or_insert_with(Grade::default);
    *channel_mut(&mut g.curves, ch) = pts;
    if g.is_none() {
        c.grade = None;
    }
}
