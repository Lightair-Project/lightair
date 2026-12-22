//! The lists that open from the bar, and the small time's menu. A list is over the part it belongs to;
//! None is first where there may be none.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_platform::overlay::Frame;

use super::kept::Device;
use super::surfaces::{self, Piece};
use super::{Anchor, Phase, Quick, bar, icon, look, pick};
use crate::ui::{self, ScrollY};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Display,
    Window,
    Area,
    Camera,
    Mic,
    /// Only when it was refused: how to turn it on.
    Sound,
    /// Record's: Raw.
    Record,
    /// The small time's.
    Pill,
}

/// What a row does.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    Display(usize),
    Window(super::desk::Win),
    Size((u32, u32)),
    Camera(Option<Device>),
    Mic(Option<Device>),
    /// Opens the permission's page of the system's settings.
    TurnOn(&'static str),
    Raw,
    Icon(u32),
}

/// What's at a row's right.
#[derive(Debug, Clone, PartialEq)]
enum Right {
    Nothing,
    Text(String),
    /// How loud this microphone is.
    Level(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Line {
    Row {
        name: String,
        more: Option<String>,
        right: Right,
        checked: bool,
        off: bool,
        act: Act,
    },
    Rule,
    /// Something the system refuses, with the way to turn it on.
    Refused {
        name: &'static str,
        what: &'static str,
    },
    Raw(bool),
}

const ROW: f64 = 32.0;
const REFUSED: f64 = 40.0;
const RULE: f64 = 11.0;
const PAD: f64 = 5.0;
/// The rows shown before a list scrolls.
const MOST: usize = 10;
/// The room around a list for its shadow.
const AROUND: f64 = 26.0;

fn row(name: impl Into<String>, checked: bool, right: Right, act: Act) -> Line {
    Line::Row { name: name.into(), more: None, right, checked, off: false, act }
}

fn lines(q: &Quick, menu: Menu) -> Vec<Line> {
    let connected = q.connected.clone().unwrap_or_default();
    match menu {
        Menu::Display => q
            .desk
            .screens
            .iter()
            .enumerate()
            .map(|(n, s)| row(&s.name, n == q.display_chosen(), Right::Text(s.size_text()), Act::Display(n)))
            .collect(),
        Menu::Window => q
            .windows
            .iter()
            .map(|w| {
                let (name, more) = w.names();
                Line::Row {
                    name,
                    more,
                    right: if w.hidden { Right::Text("Hidden".into()) } else { Right::Nothing },
                    checked: q.window.as_ref().is_some_and(|c| c.id == w.id),
                    off: false,
                    act: Act::Window(w.clone()),
                }
            })
            .collect(),
        Menu::Area => pick::SIZES
            .into_iter()
            .map(|(size, shape)| Line::Row {
                name: format!("{} × {}", size.0, size.1),
                more: None,
                right: Right::Text(shape.into()),
                checked: q.area_size() == Some(size),
                off: !q.size_fits(size),
                act: Act::Size(size),
            })
            .collect(),
        Menu::Camera => {
            let on = q.camera().map(|c| c.id.clone());
            let mut out = vec![row("None", on.is_none(), Right::Nothing, Act::Camera(None))];
            if bar::refused(q.allowed.camera) {
                out.extend([Line::Rule, Line::Refused { name: "Camera is off", what: "camera" }]);
            } else {
                out.extend(
                    connected.cameras.into_iter().map(|c| {
                        row(&c.name, on.as_ref() == Some(&c.id), Right::Nothing, Act::Camera(Some(c.clone())))
                    }),
                );
            }
            out
        }
        Menu::Mic => {
            let on = q.mic().map(|m| m.id);
            let mut out = vec![row("None", on.is_none(), Right::Nothing, Act::Mic(None))];
            if bar::refused(q.allowed.mic) {
                out.extend([Line::Rule, Line::Refused { name: "Mic is off", what: "microphone" }]);
            } else {
                out.extend(connected.mics.into_iter().map(|m| {
                    row(&m.name, on.as_ref() == Some(&m.id), Right::Level(m.id.clone()), Act::Mic(Some(m.clone())))
                }));
            }
            out
        }
        Menu::Sound => vec![Line::Refused { name: "System sound is off", what: "audio" }],
        Menu::Record => vec![Line::Raw(q.kept.raw)],
        Menu::Pill => {
            let paused = q.phase == Phase::Paused;
            let icon = |name: &str, id, right| row(name, false, right, Act::Icon(id));
            vec![
                icon("Stop", icon::STOP, Right::Text(icon::shortcut())),
                icon(if paused { "Resume" } else { "Pause" }, icon::PAUSE, Right::Nothing),
                Line::Rule,
                icon("Restart", icon::RESTART, Right::Nothing),
                icon("Discard", icon::DISCARD, Right::Nothing),
            ]
        }
    }
}

fn wide(menu: Menu) -> f64 {
    match menu {
        Menu::Display => 270.0,
        Menu::Window => 340.0,
        Menu::Area | Menu::Mic => 250.0,
        Menu::Camera => 240.0,
        Menu::Sound => 270.0,
        Menu::Record => 262.0,
        Menu::Pill => 200.0,
    }
}

fn high(lines: &[Line]) -> f64 {
    let of = |l: &Line| match l {
        Line::Row { .. } => ROW,
        Line::Rule => RULE,
        Line::Refused { .. } => REFUSED,
        Line::Raw(_) => 50.0,
    };
    let all = lines.iter().map(of).sum::<f64>().max(ROW);
    all.min(ROW * (MOST as f64 + 0.5)) + 2.0 * PAD + 2.0
}

impl Quick {
    pub fn open_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = Some(menu);
        self.row = None;
        match menu {
            // (as they are now)
            Menu::Window => self.list_windows(cx),
            Menu::Camera | Menu::Mic => self.look_for_devices(cx),
            _ => {}
        }
        if menu == Menu::Mic {
            self.open_ears();
        }
        self.redraw(&[Piece::Bar, Piece::Menu], cx);
        self.sync(cx);
    }

    pub fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        if self.menu == Some(menu) { self.close_menu(cx) } else { self.open_menu(menu, cx) }
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.row = None;
        self.open_ears();
        self.redraw(&[Piece::Bar], cx);
        self.sync(cx);
    }

    /// Something else has the keyboard now: the small time's menu goes.
    pub fn menu_left(&mut self, cx: &mut Context<Self>) {
        if self.menu == Some(Menu::Pill) {
            self.close_menu(cx);
        }
    }

    /// The keys go to the next row that can be picked, or the one before.
    pub(super) fn step_row(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(menu) = self.menu else { return };
        let lines = lines(self, menu);
        let can = |n: usize| matches!(&lines[n], Line::Row { off: false, .. } | Line::Raw(_) | Line::Refused { .. });
        let count = lines.len() as isize;
        let from = self.row.map_or(if by > 0 { -1 } else { count }, |r| r as isize);
        let next = (1..=count).map(|k| (from + k * by).rem_euclid(count) as usize).find(|n| can(*n));
        self.row = next;
        self.redraw(&[Piece::Menu], cx);
    }

    pub(super) fn take_row(&mut self, cx: &mut Context<Self>) {
        let (Some(menu), Some(n)) = (self.menu, self.row) else { return };
        let act = match lines(self, menu).into_iter().nth(n) {
            Some(Line::Row { act, off: false, .. }) => act,
            Some(Line::Raw(_)) => Act::Raw,
            Some(Line::Refused { what, .. }) => Act::TurnOn(what),
            _ => return,
        };
        self.act(act, cx);
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Display(n) => self.pick_display(n, cx),
            Act::Window(w) => self.pick_window(w, cx),
            Act::Size(s) => self.pick_size(s, cx),
            Act::Camera(c) => self.pick_camera(c, cx),
            Act::Mic(m) => self.pick_mic(m, cx),
            Act::TurnOn(what) => self.settings(what, cx),
            Act::Raw => {
                self.kept.raw = !self.kept.raw;
                self.kept.save();
                self.redraw(&[Piece::Menu], cx);
            }
            Act::Icon(id) => {
                self.close_menu(cx);
                self.picked(id, cx);
            }
        }
    }

    /// Where a list's window goes, and the units there: over its part of the bar, or beside the small
    /// time.
    pub(super) fn menu_at(&self, menu: Menu) -> Option<(Frame, f64)> {
        let lines = lines(self, menu);
        let (s, x, foot, under) = if menu == Menu::Pill {
            let (pill, s) = self.pill_at();
            let w = wide(menu) * s.unit;
            let pill = super::pill::itself(&pill, s.unit);
            let x = if pill.x + pill.w / 2.0 > s.frame.x + s.frame.w / 2.0 { pill.x + pill.w - w } else { pill.x };
            (s, x, pill.y - 8.0 * s.unit, pill.y + pill.h + 8.0 * s.unit)
        } else {
            let s = self.desk.screens.get(self.on)?;
            let anchor = match menu {
                Menu::Display => Anchor::Display,
                Menu::Window => Anchor::Window,
                Menu::Area => Anchor::Area,
                Menu::Camera => Anchor::Camera,
                Menu::Mic => Anchor::Mic,
                Menu::Sound => Anchor::Sound,
                _ => Anchor::Record,
            };
            let part = self.anchor(anchor)?;
            let x = if menu == Menu::Record { part.x + part.w - wide(menu) * s.unit } else { part.x };
            (s, x, bar::top(&bar::frame(s), s.unit) - 5.0 * s.unit, f64::MAX)
        };
        let u = s.unit;
        let (w, h) = (wide(menu) * u, high(&lines) * u);
        let x = x.clamp(s.frame.x + 8.0 * u, (s.frame.x + s.frame.w - w - 8.0 * u).max(s.frame.x));
        // (no room above it: under it)
        let y = if foot - h < s.frame.y + 8.0 * u { under.min(s.frame.y + s.frame.h - h) } else { foot - h };
        let a = AROUND * u;
        Some((Frame::new((x - a).round(), (y - a).round(), w + 2.0 * a, h + 2.0 * a), u))
    }
}

pub struct MenuView {
    quick: Entity<Quick>,
}

impl MenuView {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> MenuView {
        surfaces::follow(&quick, Piece::Menu, cx);
        MenuView { quick }
    }

    fn does(&self, act: Act) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let quick = self.quick.clone();
        move |_, _, cx| quick.update(cx, |q, cx| q.act(act.clone(), cx))
    }

    fn line(&self, n: usize, line: Line, q: &Quick) -> AnyElement {
        let keyed = q.row == Some(n);
        match line {
            Line::Rule => div().flex_none().h(px(1.)).mx(px(4.)).my(px(5.)).bg(look::line()).into_any_element(),
            Line::Refused { name, what } => div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(9.))
                .h(px(REFUSED as f32))
                .pl(px(9.))
                .pr(px(4.))
                .child(look::icon("triangle-alert", 15., look::amber()))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(look::button("quick-turn-on", "Turn on", false).on_click(self.does(Act::TurnOn(what))))
                .into_any_element(),
            Line::Raw(on) => div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(3.))
                .pt(px(5.))
                .pb(px(6.))
                .px(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Raw"))
                        .child(ui::switch_small("quick-raw", on).on_click(self.does(Act::Raw))),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(look::text_quiet())
                        .child("Also keep every part, for the Editor"),
                )
                .into_any_element(),
            Line::Row { name, more, right, checked, off, act } => {
                let right = match right {
                    Right::Nothing => None,
                    Right::Text(t) => Some(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if off { look::text_off() } else { look::text_quiet() })
                            .whitespace_nowrap()
                            .child(t)
                            .into_any_element(),
                    ),
                    Right::Level(id) => q.loudness(&id).map(|bars| look::level(bars).into_any_element()),
                };
                div()
                    .id(("quick-row", n))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(9.))
                    .h(px(ROW as f32))
                    .px(px(9.))
                    .rounded(px(7.))
                    .when(off, |d| d.text_color(look::text_off()))
                    .when(keyed, |d| d.bg(look::hot()))
                    .when(q.menu != Some(Menu::Pill), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .w(px(14.))
                                .when(checked, |d| d.child(look::icon("check", 14., look::text()))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.))
                            .child(
                                div()
                                    .min_w_0()
                                    .when(more.is_some(), |d| d.flex_none().max_w(px(130.)))
                                    .truncate()
                                    .child(name),
                            )
                            .children(
                                more.map(|m| {
                                    div().flex_1().min_w_0().truncate().text_color(look::text_quiet()).child(m)
                                }),
                            ),
                    )
                    .children(right)
                    .when(!off, |d| d.cursor_pointer().hover(|s| s.bg(look::hot())).on_click(self.does(act)))
                    .into_any_element()
            }
        }
    }
}

impl Render for MenuView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Menu);
        let q = self.quick.read(cx);
        let Some(menu) = q.menu else { return look::piece(cx) };
        let all = lines(q, menu);
        let empty = all.is_empty();
        let rows: Vec<AnyElement> = all.into_iter().enumerate().map(|(n, l)| self.line(n, l, q)).collect();
        look::piece(cx).p(px(AROUND as f32)).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .p(px(PAD as f32))
                .rounded(px(11.))
                .bg(look::raised())
                .border_1()
                .border_color(look::line())
                .shadow(look::shadow())
                .child(
                    div().id("quick-list").flex().flex_col().size_full().scroll_y("quick-list").children(rows).when(
                        empty,
                        |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .h(px(ROW as f32))
                                    .px(px(9.))
                                    .text_color(look::text_quiet())
                                    .child("No windows are open"),
                            )
                        },
                    ),
                ),
        )
    }
}
