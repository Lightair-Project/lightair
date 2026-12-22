//! Choosing what to record: a display, a window or an area. Pointing at a display or window chooses
//! it, a click keeps a window; an area is drawn, moved and sized.

use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_capture::screen::{Area, Target};
use lightair_platform::overlay::Frame;

use super::desk::Win;
use super::kept::{AreaKept, Corner, Kind, WindowKept};
use super::menu::Menu;
use super::surfaces::Piece;
use super::{Phase, Quick, bubble};
use crate::permissions::State as Permission;
use crate::ui::motion::{self, Eased};

/// What's chosen, where it's drawn lit: it eases to a new one.
#[derive(Debug, Clone, Default)]
pub struct Lit {
    /// The display it's on.
    screen: usize,
    target: Option<Frame>,
    at: Option<[Eased; 4]>,
}

impl Lit {
    pub fn target(&self) -> Option<(Frame, usize)> {
        self.target.map(|f| (f, self.screen))
    }

    pub fn screen(&self) -> usize {
        self.screen
    }

    /// Where it's drawn now.
    pub fn now(&self) -> Option<Frame> {
        let now = Instant::now();
        let [x, y, w, h] = self.at.as_ref()?.map(|e| e.value(now) as f64);
        Some(Frame::new(x, y, w, h))
    }

    pub fn moving(&self) -> bool {
        let now = Instant::now();
        self.at.as_ref().is_some_and(|a| a.iter().any(|e| e.moving(now)))
    }

    /// Heads for `to` (`ease`), or is there at once. Whether it's somewhere new.
    fn set(&mut self, to: Option<(Frame, usize)>, ease: bool) -> bool {
        if self.target() == to {
            return false;
        }
        self.target = to.map(|t| t.0);
        let Some((f, screen)) = to else {
            self.at = None;
            return true;
        };
        self.screen = screen;
        let sides = [f.x, f.y, f.w, f.h].map(|v| v as f32);
        match &mut self.at {
            Some(at) if ease => {
                let now = Instant::now();
                at.iter_mut().zip(sides).for_each(|(e, v)| {
                    e.toward(v, now);
                });
            }
            at => *at = Some(sides.map(Eased::new)),
        }
        true
    }
}

/// What the pressed button is moving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grab {
    /// A new area from this corner; what was there before.
    NewArea { from: (f64, f64), before: Option<(usize, Frame)> },
    /// The area, held this far from its corner.
    Area { by: (f64, f64) },
    /// One of its handles: which sides move (-1: left or top, 1: right or bottom).
    Edge { sides: (i8, i8), from: Frame },
    /// The camera, held this far from its corner.
    Bubble { by: (f64, f64) },
    /// Its size, from its top left corner.
    BubbleSize { corner: (f64, f64) },
}

/// How the pointer has been moving: a window it only crosses on its way isn't chosen.
#[derive(Debug, Clone, Copy, Default)]
pub struct Trail {
    last: Option<((f64, f64), Instant)>,
    /// Units a second.
    speed: f64,
    /// Counts the moves, so a rest is known by none having come since.
    pub moves: u64,
}

/// Slower than this, the pointer is pointing.
const POINTING: f64 = 700.0;
/// Or resting this long.
const REST: Duration = Duration::from_millis(90);
/// The least an area measures each way.
const LEAST: f64 = 48.0;
/// How far from an area's handle a press still takes it.
const REACH: f64 = 10.0;

impl Trail {
    fn moved(&mut self, to: (f64, f64)) {
        let now = Instant::now();
        if let Some((from, at)) = self.last {
            let secs = now.duration_since(at).as_secs_f64().max(0.001);
            let speed = (to.0 - from.0).hypot(to.1 - from.1) / secs;
            self.speed = if secs > 0.1 { speed } else { self.speed * 0.5 + speed * 0.5 };
        }
        self.last = Some((to, now));
        self.moves += 1;
    }
}

/// The exact sizes an area can be given, in pixels of the recording.
pub const SIZES: [((u32, u32), &str); 4] =
    [((1920, 1080), "Wide"), ((1280, 720), "Wide"), ((1080, 1080), "Square"), ((1080, 1920), "Tall")];

/// The area's edge handles: which sides each moves, and where it is (shares).
pub const HANDLES: [(i8, i8); 8] = [(-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0)];

pub fn handle_at(f: &Frame, (h, v): (i8, i8)) -> (f64, f64) {
    (f.x + f.w * (h as f64 + 1.0) / 2.0, f.y + f.h * (v as f64 + 1.0) / 2.0)
}

/// `f` moved, and made smaller if it must be, to be inside `within`.
fn inside(f: Frame, within: &Frame) -> Frame {
    let (w, h) = (f.w.min(within.w), f.h.min(within.h));
    let x = f.x.clamp(within.x, within.x + within.w - w);
    let y = f.y.clamp(within.y, within.y + within.h - h);
    Frame::new(x, y, w, h)
}

impl Quick {
    // ------------------------------------------------------------ what's chosen

    /// What was chosen last, or what stands in for it: a display that's gone gives way to the
    /// one the pointer is on, a window that's closed to another of its app's.
    pub(super) fn begin_picking(&mut self, cx: &mut Context<Self>) {
        self.pinned = false;
        self.display = self.kept.display.as_ref().and_then(|d| self.desk.named(d)).unwrap_or(self.pointed);
        self.area = self.kept_area();
        self.window = None;
        self.light(false, cx);
        if self.allowed.screen == Permission::Allowed {
            self.list_windows(cx);
        }
    }

    /// Lists the windows on a thread, for the list and to find the last one again.
    pub(super) fn list_windows(&mut self, cx: &mut Context<Self>) {
        let list = self.desk.lister();
        let listed = cx.background_executor().spawn(async move { list() });
        cx.spawn(async move |this, cx| {
            let windows = listed.await;
            let _ = this.update(cx, |q, cx| {
                q.windows = windows;
                if q.window.is_none() {
                    let found = q.find_window();
                    q.window = found;
                    if q.kind() == Kind::Window {
                        q.light(false, cx);
                    }
                }
                q.redraw(&[Piece::Menu, Piece::Bar], cx);
                q.sync(cx);
            });
        })
        .detach();
    }

    /// The last window recorded, another of its app's, or the front one.
    fn find_window(&self) -> Option<Win> {
        let shown = || self.windows.iter().filter(|w| !w.hidden);
        self.kept
            .window
            .as_ref()
            .and_then(|k| {
                shown().find(|w| w.app == k.app && w.title == k.title).or_else(|| shown().find(|w| w.app == k.app))
            })
            .or_else(|| shown().next())
            .cloned()
    }

    /// The last area, on its display, if it still fits there; else one in the middle.
    fn kept_area(&self) -> Option<(usize, Frame)> {
        let known = self.kept.area.as_ref().and_then(|a| {
            let n = self.desk.named(&a.display)?;
            let s = self.desk.screens.get(n)?;
            let f = Frame::new(
                s.frame.x + a.x as f64 / s.pixels,
                s.frame.y + a.y as f64 / s.pixels,
                a.width as f64 / s.pixels,
                a.height as f64 / s.pixels,
            );
            Some((n, inside(f, &s.frame)))
        });
        known.or_else(|| {
            let s = self.desk.screens.get(self.pointed)?;
            let (w, h) = ((s.work.w * 0.52).round(), (s.work.w * 0.52 * 9.0 / 16.0).round().min(s.work.h * 0.7));
            let f = Frame::new(s.work.x + (s.work.w - w) / 2.0, s.work.y + (s.work.h - h) * 0.36, w, h);
            Some((self.pointed, whole(f)))
        })
    }

    /// Lights what's chosen.
    pub(super) fn light(&mut self, ease: bool, cx: &mut Context<Self>) {
        let to = match self.kept.kind {
            Kind::Display => self.desk.screens.get(self.display).map(|s| (s.frame, self.display)),
            Kind::Window => self.window.as_ref().filter(|w| !w.hidden).map(|w| {
                let middle = (w.frame.x + w.frame.w / 2.0, w.frame.y + w.frame.h / 2.0);
                (w.frame, self.desk.at(middle))
            }),
            Kind::Area => self.area.map(|(n, f)| (f, n)),
        };
        if self.lit.set(to, ease) {
            self.redraw(&[Piece::Shade(0), Piece::Bar, Piece::Bubble, Piece::Tools], cx);
            self.sync(cx);
            self.move_on(cx);
        }
    }

    /// The lit part or the camera is on its way somewhere.
    fn travels(&self) -> bool {
        self.lit.moving() || self.slide.is_some_and(|(_, e)| e.moving(Instant::now()))
    }

    /// Draws while the lit part eases to a new place, and no longer.
    pub(super) fn move_on(&mut self, cx: &mut Context<Self>) {
        if !self.travels() || std::mem::replace(&mut self.moving, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(8)).await;
                let more = this.update(cx, |q, cx| {
                    q.redraw(&[Piece::Shade(0)], cx);
                    q.sync(cx);
                    q.moving = q.travels();
                    q.moving
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The chosen window moved, was sized or closed.
    pub(super) fn follow_window(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.window.as_mut().filter(|_| self.kept.kind == Kind::Window) else { return };
        match self.desk.place_of(w.id) {
            Some(f) if f != w.frame || w.hidden => {
                w.frame = f;
                w.hidden = false;
                self.light(true, cx);
            }
            Some(_) => {}
            None if w.hidden => {}
            None => {
                self.window = None;
                self.pinned = false;
                self.light(true, cx);
            }
        }
    }

    /// What the recorder is told to record.
    pub(super) fn target(&self) -> Option<Target> {
        match self.kept.kind {
            Kind::Display => Some(Target::Display(self.desk.screens.get(self.display)?.id.clone())),
            Kind::Window => Some(Target::Window(self.window.as_ref()?.id)),
            Kind::Area => {
                let a = self.area_pixels()?;
                Some(Target::Area(Area { display: a.display, x: a.x, y: a.y, width: a.width, height: a.height }))
            }
        }
    }

    /// The area in its display's pixels, its sides even.
    fn area_pixels(&self) -> Option<AreaKept> {
        let (n, f) = self.area?;
        let s = self.desk.screens.get(n)?;
        let px = |v: f64| (v * s.pixels).round().max(0.0) as u32;
        Some(AreaKept {
            display: s.id.clone(),
            x: px(f.x - s.frame.x),
            y: px(f.y - s.frame.y),
            width: px(f.w) & !1,
            height: px(f.h) & !1,
        })
    }

    /// The size an area is recorded at.
    pub fn area_size(&self) -> Option<(u32, u32)> {
        self.area_pixels().map(|a| (a.width, a.height))
    }

    /// Remembers what's chosen now.
    pub(super) fn keep_choice(&mut self) {
        match self.kept.kind {
            Kind::Display => {
                self.kept.display = self.desk.screens.get(self.display).map(|s| s.id.clone());
            }
            Kind::Window => {
                if let Some(w) = &self.window {
                    self.kept.window = Some(WindowKept { app: w.app.clone(), title: w.title.clone() });
                }
            }
            Kind::Area => self.kept.area = self.area_pixels(),
        }
        self.kept.save();
    }

    // ------------------------------------------------------------ from the bar and its lists

    /// Display, Window or Area was clicked: that kind, or its list when it's the one already.
    pub fn pick_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let list = match kind {
            Kind::Display => Menu::Display,
            Kind::Window => Menu::Window,
            Kind::Area => Menu::Area,
        };
        if self.kept.kind == kind {
            return if self.menu == Some(list) { self.close_menu(cx) } else { self.open_menu(list, cx) };
        }
        if self.menu.is_some() {
            self.close_menu(cx);
        }
        self.kept.kind = kind;
        self.pinned = false;
        self.light(true, cx);
        self.redraw(&[Piece::Bar, Piece::Shade(0)], cx);
    }

    pub fn pick_display(&mut self, n: usize, cx: &mut Context<Self>) {
        self.display = n;
        self.kept.display = self.desk.screens.get(n).map(|s| s.id.clone());
        self.close_menu(cx);
        self.light(true, cx);
    }

    /// A window from the list: a hidden one is brought to the front.
    pub fn pick_window(&mut self, win: Win, cx: &mut Context<Self>) {
        if win.hidden && self.desk.made.is_none() {
            super::desk::bring_forward(&win);
        }
        self.pinned = true;
        self.window = Some(win);
        self.close_menu(cx);
        self.light(true, cx);
        self.redraw(&[Piece::Bar], cx);
    }

    /// Gives the area an exact size, about its own middle.
    pub fn pick_size(&mut self, size: (u32, u32), cx: &mut Context<Self>) {
        self.close_menu(cx);
        let Some((n, f)) = self.area else { return };
        let Some(s) = self.desk.screens.get(n) else { return };
        let (w, h) = (size.0 as f64 / s.pixels, size.1 as f64 / s.pixels);
        let sized = Frame::new((f.x + (f.w - w) / 2.0).round(), (f.y + (f.h - h) / 2.0).round(), w, h);
        self.area = Some((n, inside(sized, &s.frame)));
        self.light(true, cx);
    }

    /// Whether an exact size fits the area's display.
    pub fn size_fits(&self, size: (u32, u32)) -> bool {
        let Some(s) = self.area.and_then(|(n, _)| self.desk.screens.get(n)) else { return false };
        size.0 as f64 <= s.frame.w * s.pixels + 0.5 && size.1 as f64 <= s.frame.h * s.pixels + 0.5
    }

    pub fn display_chosen(&self) -> usize {
        self.display
    }

    // ------------------------------------------------------------ the pointer over the dimming

    /// Where the pointer is on the desktop, for an event at `at` in a piece's window. (The system's own
    /// word: the window may have moved since the event. A check's pieces are all in one window
    /// whose corner is the desktop's.)
    pub fn point(&self, at: Point<Pixels>) -> (f64, f64) {
        if self.desk.made.is_some() { (f32::from(at.x) as f64, f32::from(at.y) as f64) } else { self.desk.pointer() }
    }

    pub fn pointer_moved(&mut self, p: (f64, f64), cx: &mut Context<Self>) {
        if let Some(m) = &mut self.desk.made {
            m.pointer = p;
        }
        if self.grab.is_some() {
            return self.drag(p, cx);
        }
        if self.phase != Phase::Bar || self.ask.is_some() || self.menu.is_some() {
            return;
        }
        self.trail.moved(p);
        let n = self.desk.at(p);
        if n != self.pointed {
            // the bar is on the display the pointer is on
            self.pointed = n;
            self.on = n;
            if self.kept.kind == Kind::Display {
                self.display = n;
                self.light(true, cx);
            }
            self.redraw(&[Piece::Bar], cx);
            self.sync(cx);
        }
        if self.kept.kind == Kind::Window && !self.pinned {
            if self.trail.speed < POINTING {
                self.point_at_window(p, false, cx);
            } else {
                let moves = self.trail.moves;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(REST).await;
                    let _ = this.update(cx, |q, cx| {
                        if q.trail.moves == moves && q.phase == Phase::Bar && !q.pinned {
                            q.point_at_window(p, false, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Chooses the window under a point, if there's one; a click keeps it.
    fn point_at_window(&mut self, p: (f64, f64), click: bool, cx: &mut Context<Self>) {
        let Some(found) = self.desk.window_at(p) else { return };
        self.pinned |= click;
        if self.window.as_ref() != Some(&found) {
            self.window = Some(found);
            self.light(true, cx);
            self.redraw(&[Piece::Bar], cx);
        }
    }

    /// The button went down on the dimming.
    pub fn press(&mut self, p: (f64, f64), cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return self.close_menu(cx);
        }
        if self.phase != Phase::Bar || self.ask.is_some() {
            return;
        }
        match self.kept.kind {
            Kind::Display => {
                let n = self.desk.at(p);
                if n != self.display {
                    self.display = n;
                    self.light(true, cx);
                }
            }
            Kind::Window => self.point_at_window(p, true, cx),
            Kind::Area => {
                self.grab = Some(match self.area.map(|(_, f)| (f, self.edge_at(&f, p))) {
                    Some((from, Some(sides))) => Grab::Edge { sides, from },
                    Some((f, None)) if f.contains(p.0, p.1) => Grab::Area { by: (p.0 - f.x, p.1 - f.y) },
                    _ => Grab::NewArea { from: p, before: self.area },
                });
            }
        }
    }

    /// The handle of an area under a point.
    pub fn edge_at(&self, f: &Frame, p: (f64, f64)) -> Option<(i8, i8)> {
        let unit = self.desk.screens.get(self.lit.screen()).map_or(1.0, |s| s.unit);
        HANDLES.into_iter().find(|h| {
            let (x, y) = handle_at(f, *h);
            (x - p.0).hypot(y - p.1) <= REACH * unit
        })
    }

    fn drag(&mut self, p: (f64, f64), cx: &mut Context<Self>) {
        let Some(grab) = self.grab else { return };
        match grab {
            Grab::NewArea { from, .. } => {
                let n = self.desk.at(from);
                let Some(s) = self.desk.screens.get(n) else { return };
                let to = clamp(p, &s.frame);
                if (to.0 - from.0).hypot(to.1 - from.1) < 4.0 {
                    return;
                }
                self.area = Some((n, whole(between(from, to))));
            }
            Grab::Area { by } => {
                let Some((n, f)) = self.area else { return };
                let Some(s) = self.desk.screens.get(n) else { return };
                let to = Frame::new((p.0 - by.0).round(), (p.1 - by.1).round(), f.w, f.h);
                self.area = Some((n, inside(to, &s.frame)));
            }
            Grab::Edge { sides, from } => {
                let Some((n, _)) = self.area else { return };
                let Some(s) = self.desk.screens.get(n) else { return };
                let p = clamp(p, &s.frame);
                let side = |which: i8, at: f64, len: f64, p: f64| match which {
                    -1 => (p.min(at + len - LEAST), at + len),
                    1 => (at, p.max(at + LEAST)),
                    _ => (at, at + len),
                };
                let (l, r) = side(sides.0, from.x, from.w, p.0);
                let (t, b) = side(sides.1, from.y, from.h, p.1);
                self.area = Some((n, whole(Frame::new(l, t, r - l, b - t))));
            }
            Grab::Bubble { by } => {
                let Some((lit, _)) = self.lit.target() else { return };
                let Some((b, _)) = self.bubble_frame() else { return };
                let b = inside(Frame::new(p.0 - by.0, p.1 - by.1, b.w, b.h), &lit);
                self.kept.bubble.corner = None;
                self.kept.bubble.middle = ((b.x + b.w / 2.0 - lit.x) / lit.w, (b.y + b.h / 2.0 - lit.y) / lit.h);
                self.redraw(&[Piece::Shade(0)], cx);
                return self.sync(cx);
            }
            Grab::BubbleSize { corner } => {
                let Some((lit, _)) = self.lit.target() else { return };
                let most = (lit.x + lit.w - corner.0).min(lit.y + lit.h - corner.1);
                let side = (p.0 - corner.0).max(p.1 - corner.1).min(most);
                let short = lit.w.min(lit.h).max(1.0);
                self.kept.bubble.size = (side / short).clamp(bubble::LEAST, bubble::MOST);
                self.kept.bubble.corner = None;
                let side = self.kept.bubble.size * short;
                self.kept.bubble.middle =
                    ((corner.0 + side / 2.0 - lit.x) / lit.w, (corner.1 + side / 2.0 - lit.y) / lit.h);
                self.redraw(&[Piece::Bubble], cx);
                return self.sync(cx);
            }
        }
        self.light(false, cx);
        self.redraw(&[Piece::Shade(0)], cx);
    }

    /// The button came up.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        match self.grab.take() {
            Some(Grab::NewArea { before, .. }) => {
                // (a click, or too small to have been meant)
                if self.area.is_some_and(|(_, f)| f.w < LEAST || f.h < LEAST) {
                    self.area = before;
                    self.light(true, cx);
                }
                self.redraw(&[Piece::Shade(0)], cx);
            }
            Some(Grab::Bubble { .. }) => self.drop_bubble(cx),
            Some(Grab::BubbleSize { .. }) => {
                self.redraw(&[Piece::Bubble, Piece::Tools], cx);
                self.sync(cx);
            }
            Some(_) => self.redraw(&[Piece::Shade(0)], cx),
            None => {}
        }
    }

    pub fn grabbing(&self) -> Option<Grab> {
        self.grab
    }

    pub(super) fn grab_bubble(&mut self, grab: Grab) {
        self.grab = Some(grab);
    }

    /// The camera was let go: near a corner of what's chosen, it goes into it.
    fn drop_bubble(&mut self, cx: &mut Context<Self>) {
        let (Some((lit, _)), Some((b, unit))) = (self.lit.target(), self.bubble_frame()) else { return };
        let near = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight].into_iter().find(|c| {
            let to = bubble::in_corner(*c, &lit, b.w, unit);
            (to.x - b.x).hypot(to.y - b.y) <= bubble::SNAP * unit
        });
        if let Some(corner) = near {
            self.kept.bubble.corner = Some(corner);
            let mut slide = Eased::new(0.0).with(motion::FAST, motion::Curve::Out);
            slide.toward(1.0, Instant::now());
            self.slide = Some(((b.x, b.y), slide));
            self.move_on(cx);
        }
        self.redraw(&[Piece::Bubble, Piece::Tools, Piece::Shade(0)], cx);
        self.sync(cx);
    }
}

fn clamp(p: (f64, f64), within: &Frame) -> (f64, f64) {
    (p.0.clamp(within.x, within.x + within.w), p.1.clamp(within.y, within.y + within.h))
}

fn between(a: (f64, f64), b: (f64, f64)) -> Frame {
    Frame::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// Its edges on whole units.
fn whole(f: Frame) -> Frame {
    let (l, t) = (f.x.round(), f.y.round());
    Frame::new(l, t, (f.x + f.w).round() - l, (f.y + f.h).round() - t)
}
