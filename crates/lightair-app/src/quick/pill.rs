//! The small time, on screen while recording when the icon can't show it: always on Windows (its
//! icons hold no text), and on a Mac whose menu bar is full, hidden or behind the notch. A click
//! stops, a drag puts it anywhere, and a right click opens the icon's own menu; so does the "…"
//! that comes beside it under the pointer, for pausing, starting over or throwing it away.

use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_platform::overlay::Frame;

use super::desk::Screen;
use super::menu::Menu;
use super::surfaces::{self, Piece};
use super::{Phase, Quick, look};
use crate::ui::motion::{self, Curve, Eased};

const HIGH: f64 = 30.0;
/// The room around it for its shadow: little, since clicks there don't reach what's under it.
const AROUND: f64 = 9.0;
/// How much wider it is with its "…".
const MORE: f64 = 28.0;
/// Where it is until it's been put somewhere: this far from the display's bottom right corner.
const EDGE: f64 = 22.0;
/// How far the pointer goes before a press is a drag.
const SLACK: f64 = 4.0;

/// The button is down on it.
#[derive(Debug, Clone, Copy)]
struct Press {
    /// Where it went down.
    from: (f64, f64),
    /// How far that is from the pill's corner.
    by: (f64, f64),
    /// It has gone far enough to be a drag.
    drag: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PillState {
    hot: bool,
    press: Option<Press>,
}

/// How wide it is for a time.
fn width(time: &str) -> f64 {
    let text: f64 = time.chars().map(|c| if c == ':' { 4.4 } else { 8.3 }).sum();
    11.0 + 10.0 + 8.0 + text.ceil() + 13.0
}

/// The pill in its window.
pub fn itself(window: &Frame, unit: f64) -> Frame {
    let a = AROUND * unit;
    Frame::new(window.x + a, window.y + a, window.w - 2.0 * a, window.h - 2.0 * a)
}

impl Quick {
    /// The pill's own place (without the "…"), on its display.
    fn pill_box(&self) -> (Frame, &Screen) {
        let kept = self.kept.pill.as_ref().and_then(|(d, x, y)| Some((self.desk.named(d)?, *x, *y)));
        let n = kept.map_or(self.recorded_on, |k| k.0);
        let s = self.desk.screens.get(n).unwrap_or(&self.desk.screens[0]);
        let u = s.unit;
        let (w, h) = (width(&self.time()) * u, HIGH * u);
        let (x, y) = match kept {
            Some((_, x, y)) => (s.frame.x + x * s.frame.w, s.frame.y + y * s.frame.h),
            None => (s.work.x + s.work.w - w - EDGE * u, s.work.y + s.work.h - h - EDGE * u),
        };
        let x = x.clamp(s.frame.x, s.frame.x + s.frame.w - w);
        let y = y.clamp(s.frame.y, s.frame.y + s.frame.h - h);
        (Frame::new(x, y, w, h), s)
    }

    /// The "…" is on its left, the edge of the display being near its right.
    fn more_left(&self) -> bool {
        let (b, s) = self.pill_box();
        b.x + b.w + MORE * s.unit > s.frame.x + s.frame.w - 4.0 * s.unit
    }

    /// Its window's place.
    pub fn pill_at(&self) -> (Frame, &Screen) {
        let (b, s) = self.pill_box();
        let (a, more) = (AROUND * s.unit, if self.pill_open() { MORE * s.unit } else { 0.0 });
        let left = if self.more_left() { more } else { 0.0 };
        (Frame::new((b.x - left - a).round(), (b.y - a).round(), b.w + more + 2.0 * a, b.h + 2.0 * a), s)
    }

    /// The "…" shows.
    fn pill_open(&self) -> bool {
        (self.pill.hot || self.menu == Some(Menu::Pill)) && self.pill.press.is_none_or(|p| !p.drag)
    }

    fn pill_hover(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.pill.hot != on {
            self.pill.hot = on;
            self.redraw(&[Piece::Pill], cx);
            self.sync(cx);
        }
    }

    fn pill_press(&mut self, p: (f64, f64)) {
        let (b, _) = self.pill_box();
        self.pill.press = Some(Press { from: p, by: (p.0 - b.x, p.1 - b.y), drag: false });
    }

    fn pill_drag(&mut self, p: (f64, f64), cx: &mut Context<Self>) {
        let Some(Press { from, by, drag }) = self.pill.press else { return };
        if !drag && (p.0 - from.0).hypot(p.1 - from.1) < SLACK {
            return;
        }
        self.pill.press = Some(Press { from, by, drag: true });
        let (b, _) = self.pill_box();
        let n = self.desk.at(p);
        let Some(s) = self.desk.screens.get(n) else { return };
        let x = (p.0 - by.0).clamp(s.frame.x, s.frame.x + s.frame.w - b.w);
        let y = (p.1 - by.1).clamp(s.frame.y, s.frame.y + s.frame.h - b.h);
        self.kept.pill = Some((s.id.clone(), (x - s.frame.x) / s.frame.w, (y - s.frame.y) / s.frame.h));
        self.sync(cx);
    }

    /// The button came up: a drag ends where it is, a click stops.
    fn pill_release(&mut self, cx: &mut Context<Self>) {
        match self.pill.press.take() {
            Some(Press { drag: true, .. }) => {
                self.kept.save();
                self.redraw(&[Piece::Pill], cx);
                self.sync(cx);
            }
            Some(_) => self.stop(cx),
            None => {}
        }
    }
}

pub struct Pill {
    quick: Entity<Quick>,
    more: Eased,
}

impl Pill {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Pill {
        surfaces::follow(&quick, Piece::Pill, cx);
        Pill { quick, more: Eased::new(0.0).with(motion::FAST, Curve::Out) }
    }
}

impl Render for Pill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Pill);
        let q = self.quick.read(cx);
        let paused = q.phase == Phase::Paused;
        let now = Instant::now();
        let more = self.more.toward(if q.pill_open() { 1.0 } else { 0.0 }, now);
        if self.more.moving(now) {
            window.request_animation_frame();
        }
        let left = q.more_left();
        let time = q.time();
        let w = width(&time) as f32;
        let fill = motion::remembered(&ElementId::from("quick-pill-fill"), if paused { 1.0 } else { 0.0 }, now);
        let sign = if paused {
            let bar = || div().w(px(3.4)).h(px(11.)).rounded(px(1.)).bg(look::white());
            div().flex().flex_none().w(px(10.)).justify_between().child(bar()).child(bar())
        } else {
            div().flex_none().size(px(10.)).rounded(px(2.5)).bg(look::white())
        };
        let main = div()
            .id("quick-pill")
            .flex()
            .flex_none()
            .items_center()
            .w(px(w))
            .h_full()
            .pl(px(11.))
            .gap(px(8.))
            .cursor_pointer()
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
            .text_color(look::white())
            .whitespace_nowrap()
            .child(sign)
            .child(time);
        let (menu, right) = (self.quick.clone(), self.quick.clone());
        let dots = div()
            .id("quick-pill-more")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .w(px(MORE as f32 * more))
            .h_full()
            .cursor_pointer()
            .map(|d| if left { d.rounded_l_full() } else { d.rounded_r_full() })
            .hover(|s| s.bg(rgba(0x00000026)))
            .child(look::icon("ellipsis", 16., look::white()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| menu.update(cx, |q, cx| q.toggle_menu(Menu::Pill, cx)));
        let (hover, press) = (self.quick.clone(), self.quick.clone());
        let follow = self.quick.clone();
        let body = div()
            .id("quick-pill-body")
            .flex()
            .flex_none()
            .h(px(HIGH as f32))
            .rounded_full()
            .overflow_hidden()
            .bg(motion::mix_color(look::red(), rgb(0x2A2A30).into(), fill.value(now)))
            .shadow(look::small_shadow())
            .on_hover(move |on, _, cx| hover.update(cx, |q, cx| q.pill_hover(*on, cx)))
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                press.update(cx, |q, _| {
                    let p = q.point(e.position);
                    q.pill_press(p);
                });
            })
            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                right.update(cx, |q, cx| q.toggle_menu(Menu::Pill, cx));
            })
            .map(|d| if left { d.child(dots).child(main) } else { d.child(main).child(dots) });
        look::piece(cx)
            .flex()
            .items_center()
            .px(px(AROUND as f32))
            .when(left, |d| d.justify_end())
            .child(body)
            .child(motion::ticking(fill.moving(now)))
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let q = follow.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && q.read(cx).pill.press.is_some() {
                                let at = e.position;
                                q.update(cx, |q, cx| {
                                    let p = q.point(at);
                                    q.pill_drag(p, cx)
                                });
                            }
                        });
                        let q = follow.clone();
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && e.button == MouseButton::Left
                                && q.read(cx).pill.press.is_some()
                            {
                                q.update(cx, |q, cx| q.pill_release(cx));
                            }
                        });
                    },
                )
                .absolute(),
            )
    }
}
