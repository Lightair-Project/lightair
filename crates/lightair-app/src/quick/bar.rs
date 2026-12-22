//! The bar: what to record, with what, and Record. It sits above the Dock on the display the
//! pointer is on. Its microphone's level is drawn over it in a window of its own ([`Level`]), so
//! the bar itself draws only when something in it changes.

use std::time::Instant;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_platform::overlay::Frame;

use super::desk::Screen;
use super::kept::Kind;
use super::menu::Menu;
use super::surfaces::{self, Piece};
use super::{Anchor, Quick, look};
use crate::permissions::State as Permission;
use crate::ui::motion::{self, Curve, Eased};

/// The bar's height, and the room around it for its shadow.
const HIGH: f64 = 52.0;
const ABOVE: f64 = 26.0;
const BELOW: f64 = 44.0;
/// Its window's width: wider than the bar ever is.
const WIDE: f64 = 900.0;

/// Where its window goes on a display.
pub fn frame(s: &Screen) -> Frame {
    let u = s.unit;
    let bottom = s.frame.y + s.frame.h;
    let dock = s.work.y + s.work.h;
    // clear of the Dock, or as far from the edge as it would be with one
    let foot = if dock < bottom - 1.0 { dock - 12.0 * u } else { bottom - 56.0 * u };
    let w = (WIDE * u).min(s.frame.w);
    Frame::new(
        (s.frame.x + (s.frame.w - w) / 2.0).round(),
        (foot - (HIGH + ABOVE) * u).round(),
        w,
        (HIGH + ABOVE + BELOW) * u,
    )
}

/// The bar's own top, on the desktop.
pub fn top(window: &Frame, unit: f64) -> f64 {
    window.y + ABOVE * unit
}

/// What the last draw put where: a part that's somewhere else moves what's over it.
fn note(quick: &Entity<Quick>, anchor: Anchor, cx: &App) -> impl IntoElement + use<> {
    let anchors = quick.read(cx).anchors.clone();
    let quick = quick.downgrade();
    canvas(
        move |bounds, _, cx| {
            let moved = anchors.borrow_mut().insert(anchor, bounds) != Some(bounds);
            if moved && let Some(q) = quick.upgrade() {
                cx.defer(move |cx| surfaces::sync(&q, cx));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

pub struct Bar {
    quick: Entity<Quick>,
    /// How much of each kind's arrow, and of the level's place, is shown.
    arrows: [Eased; 3],
    level: Eased,
}

impl Bar {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Bar {
        surfaces::follow(&quick, Piece::Bar, cx);
        let q = quick.read(cx);
        let shown = |on: bool| Eased::new(if on { 1.0 } else { 0.0 }).with(motion::FAST, Curve::Out);
        let kinds = [Kind::Display, Kind::Window, Kind::Area];
        let arrows = kinds.map(|k| shown(q.kind() == k));
        let level = shown(q.mic().is_some());
        Bar { quick, arrows, level }
    }

    fn on<F>(&self, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<F>
    where
        F: Fn(&mut Quick, &mut Context<Quick>) + 'static,
    {
        let quick = self.quick.clone();
        move |_, _, cx| quick.update(cx, |q, cx| f(q, cx))
    }
}

/// A label as wide as it is when it's chosen, so choosing moves nothing beside it.
fn label(text: &'static str, chosen: bool) -> Div {
    let bold = div().font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().child(text);
    if chosen {
        return bold;
    }
    div().relative().child(bold.invisible()).child(
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(text),
    )
}

fn arrow(open: bool, colour: Hsla) -> impl IntoElement {
    look::icon(if open { "chevron-up" } else { "chevron-down" }, 12., colour)
}

/// A part's button: its fill eases as it's chosen or opened.
fn part(id: &'static str, filled: bool, pad: f32) -> Stateful<Div> {
    let now = Instant::now();
    let fill = motion::remembered(&ElementId::from(id), if filled { 1.0 } else { 0.0 }, now);
    let clear = Hsla { a: 0.0, ..look::chosen() };
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .h(px(34.))
        .px(px(pad))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(motion::mix_color(clear, look::chosen(), fill.value(now)))
        .hover(|s| s.bg(look::chosen()))
        .child(motion::ticking(fill.moving(now)))
}

impl Render for Bar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Bar);
        if let Some(asked) = self.quick.read(cx).asked_at {
            tracing::info!(ms = asked.elapsed().as_millis() as u64, "quick record: the bar's first frame");
            let quick = self.quick.downgrade();
            cx.defer(move |cx| {
                let _ = quick.update(cx, |q, _| q.asked_at = None);
            });
        }
        let q = self.quick.read(cx);
        let now = Instant::now();
        let (kind, open) = (q.kind(), q.menu);
        let heard = q.mic().is_some();
        let camera = q.camera().is_some() || q.is_prompting("camera");
        let mic = heard || q.is_prompting("microphone");
        let sound = q.sound_on() || q.is_prompting("audio");
        let ready = q.can_record() && q.ask != Some(super::Ask::Screen);

        let mut moving = false;
        let mut kinds = Vec::new();
        let all = [
            (Kind::Display, Menu::Display, Anchor::Display, "Display", "monitor", "quick-display"),
            (Kind::Window, Menu::Window, Anchor::Window, "Window", "app-window", "quick-window"),
            (Kind::Area, Menu::Area, Anchor::Area, "Area", "scan", "quick-area"),
        ];
        for ((k, menu, anchor, name, icon, id), eased) in all.into_iter().zip(&mut self.arrows) {
            let chosen = kind == k;
            let shown = eased.toward(if chosen { 1.0 } else { 0.0 }, now);
            moving |= eased.moving(now);
            let colour = if chosen { look::text() } else { look::text_quiet() };
            let quick = self.quick.clone();
            kinds.push(
                part(id, chosen, 10.)
                    .text_color(colour)
                    .child(look::icon(icon, 16., colour))
                    .child(div().w(px(7.)))
                    .child(label(name, chosen))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .justify_end()
                            .overflow_hidden()
                            .w(px(19. * shown))
                            .child(arrow(open == Some(menu), look::text_quiet())),
                    )
                    .child(note(&self.quick, anchor, cx))
                    .on_click(move |_, _, cx| quick.update(cx, |q, cx| q.pick_kind(k, cx))),
            );
        }

        let level = self.level.toward(if heard { 1.0 } else { 0.0 }, now);
        moving |= self.level.moving(now);
        let device = |id, on: bool, menu: Menu, anchor, name, icons: (&'static str, &'static str)| {
            let colour = if on { look::text() } else { look::text_quiet() };
            part(id, open == Some(menu), 9.)
                .text_color(colour)
                .font_weight(FontWeight::MEDIUM)
                .child(look::icon(if on { icons.0 } else { icons.1 }, 16., colour))
                .child(div().w(px(7.)))
                .child(div().whitespace_nowrap().child(name))
                .child(note(&self.quick, anchor, cx))
        };
        let gap = || div().flex_none().w(px(7.));
        let camera = device("quick-camera", camera, Menu::Camera, Anchor::Camera, "Camera", ("video", "video-off"))
            .child(gap())
            .child(arrow(open == Some(Menu::Camera), look::text_quiet()))
            .on_click(self.on(|q, cx| q.toggle_menu(Menu::Camera, cx)));
        let mic = device("quick-mic", mic, Menu::Mic, Anchor::Mic, "Mic", ("mic", "mic-off"))
            .child(div().flex().flex_none().justify_end().overflow_hidden().w(px((look::LEVEL_W + 7.) * level)).child(
                // (its place: the level itself is drawn over it)
                div().relative().flex_none().child(look::level(0)).child(note(&self.quick, Anchor::Level, cx)),
            ))
            .child(gap())
            .child(arrow(open == Some(Menu::Mic), look::text_quiet()))
            .on_click(self.on(|q, cx| q.toggle_menu(Menu::Mic, cx)));
        let sound = device("quick-sound", sound, Menu::Sound, Anchor::Sound, "System sound", ("volume-2", "volume-x"))
            .on_click(self.on(|q, cx| q.toggle_sound(cx)));

        let ink = if ready { look::ink() } else { look::text_quiet() };
        let record = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(34.))
            .rounded(px(9.))
            .overflow_hidden()
            .bg(if ready { look::white() } else { look::line() })
            .text_color(ink)
            .font_weight(FontWeight::BOLD)
            .child(
                div()
                    .id("quick-record")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h_full()
                    .pl(px(13.))
                    .pr(px(11.))
                    .rounded_l(px(9.))
                    .whitespace_nowrap()
                    .child(div().size(px(10.)).rounded_full().bg(if ready {
                        crate::ui::tok::live()
                    } else {
                        look::text_off()
                    }))
                    .child("Record")
                    .when(ready, |d| {
                        d.cursor_pointer().hover(|s| s.bg(rgb(0xE6E6E6))).on_click(self.on(|q, cx| q.record(cx)))
                    }),
            )
            .child(div().w(px(1.)).h(px(18.)).bg(if ready { rgb(0xD3D3D9) } else { rgb(0x55555E) }))
            .child(
                div()
                    .id("quick-more")
                    .flex()
                    .items_center()
                    .h_full()
                    .pl(px(7.))
                    .pr(px(8.))
                    .rounded_r(px(9.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(if ready { rgb(0xE6E6E6) } else { rgb(0x45454D) }))
                    .child(look::icon(if open == Some(Menu::Record) { "chevron-up" } else { "chevron-down" }, 13., ink))
                    .on_click(self.on(|q, cx| q.toggle_menu(Menu::Record, cx))),
            )
            .child(note(&self.quick, Anchor::Record, cx));

        if moving {
            window.request_animation_frame();
        }
        let group = || div().flex().flex_none().items_center().gap(px(2.));
        look::piece(cx).flex().flex_col().items_center().pt(px(ABOVE as f32)).child(
            div()
                .id("quick-bar")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .h(px(HIGH as f32))
                .pl(px(6.))
                .pr(px(9.))
                .rounded(px(15.))
                .bg(look::bar())
                .border_1()
                .border_color(look::line())
                .shadow(look::shadow())
                .child(
                    div()
                        .id("quick-close")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .w(px(28.))
                        .h(px(34.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|s| s.bg(look::chosen()))
                        .child(look::icon("x", 15., look::text_quiet()))
                        .on_click(self.on(|q, cx| q.close(cx))),
                )
                .child(group().children(kinds))
                .child(div().flex_none().w(px(1.)).h(px(24.)).bg(look::line()))
                .child(group().child(camera).child(mic).child(sound))
                .child(record),
        )
    }
}

/// The bar's microphone level.
pub struct Level {
    quick: Entity<Quick>,
}

impl Level {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Level {
        surfaces::follow(&quick, Piece::Level, cx);
        Level { quick }
    }
}

impl Render for Level {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Level);
        let q = self.quick.read(cx);
        let bars = q.mic().and_then(|m| q.loudness(&m.id)).unwrap_or(0);
        div().size_full().child(look::level(bars))
    }
}

/// Whether a permission stands in the way of choosing (refused before).
pub fn refused(p: Permission) -> bool {
    p == Permission::Denied
}
