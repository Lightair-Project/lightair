//! Test copies only (the shipped app is built without it): all of Quick Record in one ordinary
//! window, on a made-up desktop, driven by the check driver's `quick …` commands. Nothing of the
//! person's is looked at, dimmed or covered: the displays, windows, camera, microphones and sounds
//! are made here, and what's recorded is a film (`Setup::fed_screen`).
//!
//! `quick stage [two|narrow]` (one display, two, or one with a Dock at the side) opens the window; then `click`
//! (the icon), `move <x,y>`, `press <x,y>` (a click), `drag <x,y>><x,y>`, `right <x,y>`, `key <keys>`,
//! `allow <screen|camera|mic|sound|input> <yes|no|ask>`, `setup <json>` (merged into what's
//! remembered), `live <on|off>`, `icon <read|hidden>` (whether its time can be read), `take-away <window|mic|camera|display>`,
//! `move-window <dx,dy>`, `pick <id>` (a row of the icon's menu), `rows` (that menu, logged), `state` (logged), `drawn`
//! (how often each piece drew since the last time, logged), `finish <folder>[ | full]` (a recording made elsewhere, as if it had
//! just ended), `last`, `card <copy|open|find|edit|drop>`, `raise` / `lower`, `windows-cost` (the pieces' real windows made
//! and timed, never shown), `windows-far` (made overlays too, clear and off every display), `close-main` / `show-main`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_capture::Rect;
use lightair_host::clock::now_ns;
use lightair_host::quick_picture::{Hub, Taken};
use lightair_host::quick_sound::{SoundFeed, feed as sound_feed};
use lightair_host::quick_take::{Mic, Setup, SoundFrom};
use lightair_platform::overlay::Frame;
use lightair_platform::status_item::{Look, Row, State};

use super::desk::{Made, Screen, Win};
use super::inputs::{Connected, Ear, Eye, image};
use super::kept::{Device, Kept};
use super::surfaces::{self, Piece, Placed};
use super::{Allowed, Quick, global, home, look};
use crate::permissions::State as Permission;

const SIZE: (f64, f64) = (900.0, 780.0);
const MENU_BAR: f64 = 26.0;
const DOCK: f64 = 58.0;

struct OnStage {
    window: AnyWindowHandle,
    view: Entity<Stage>,
}

thread_local! {
    static STAGE: RefCell<Option<OnStage>> = const { RefCell::new(None) };
    static READS: Cell<bool> = const { Cell::new(true) };
}

/// Whether the made-up icon's time can be read.
pub fn icon_reads() -> bool {
    READS.get()
}

// ---------------------------------------------------------------- the made-up desktop

fn screen(id: &str, name: &str, frame: Frame, work: Frame) -> Screen {
    Screen { id: id.into(), name: name.into(), frame, work, pixels: 2.0, unit: 1.0 }
}

fn desktop(how: &str) -> Made {
    let (w, h) = SIZE;
    let two = how == "two";
    let main_h = if two { 440.0 } else { h };
    let main = Frame::new(0.0, 0.0, w, main_h);
    let work = Frame::new(0.0, MENU_BAR, w, main_h - MENU_BAR - DOCK);
    let mut screens = vec![screen("main", "Main display", main, work)];
    if two {
        let side = Frame::new(300.0, 448.0, 300.0, 152.0);
        screens.push(screen("side", "Side display", side, side));
    }
    let win = |id, app: &str, title: &str, f, hidden| Win {
        id,
        app: app.into(),
        title: title.into(),
        pid: 0,
        frame: f,
        hidden,
    };
    let mut windows = vec![
        win(11, "Swatches", "Swatches", Frame::new(66.0, 56.0, 470.0, 306.0), false),
        win(12, "To do", "This week", Frame::new(660.0, 84.0, 190.0, 200.0), false),
        win(13, "Recipes", "Bread, the long way round with a very long name", Frame::new(0.0, 0.0, 500.0, 400.0), true),
        win(14, "Mail", "Inbox", Frame::new(0.0, 0.0, 700.0, 500.0), true),
    ];
    if two {
        windows.push(win(15, "Notes", "Notes", Frame::new(340.0, 470.0, 160.0, 100.0), false));
    }
    Made { screens, windows, pointer: (560.0, 250.0) }
}

fn devices() -> Connected {
    let device = |id: &str, name: &str| Device { id: id.into(), name: name.into() };
    Connected {
        cameras: vec![device("cam-1", "Built-in camera"), device("cam-2", "Desk camera"), device("cam-3", "Phone")],
        mics: vec![device("mic-1", "Built-in mic"), device("mic-2", "Desk mic"), device("mic-3", "Headset")],
        default_mic: Some("mic-1".into()),
    }
}

pub fn ear(id: String) -> Ear {
    let bars = match id.as_str() {
        "mic-1" => 1,
        "mic-2" => 4,
        _ => 0,
    };
    Ear::made(id, bars)
}

/// A made-up camera: someone at a desk, drawn here.
pub fn eye(id: &str) -> Option<Eye> {
    let hub = Arc::new(Hub::default());
    let (w, h) = (1280usize, 720usize);
    let still = person(w, h);
    let weak = Arc::downgrade(&hub);
    std::thread::spawn(move || {
        let began = Instant::now();
        for n in 1u32.. {
            let Some(hub) = weak.upgrade() else { break };
            give(&hub, &still, (w, h));
            drop(hub);
            std::thread::sleep((Duration::from_secs(1) * n / 30).saturating_sub(began.elapsed()));
        }
    });
    let captured = lightair_host::quick_picture::fed(hub).ok()?;
    Some(Eye::new(id.to_string(), captured, 30))
}

fn give(hub: &Hub, bgra: &[u8], (w, h): (usize, usize)) {
    let size = (w as u32, h as u32);
    #[cfg(target_os = "macos")]
    let buffer = lightair_host::buffers::from_bgra(bgra, size.0, size.1);
    #[cfg(windows)]
    let buffer = {
        thread_local! {
            static COPIER: RefCell<lightair_host::buffers::Copier> =
                RefCell::new(lightair_host::buffers::Copier::new());
        }
        COPIER.with_borrow_mut(|c| c.from_memory(bgra, w * 4, size))
    };
    #[cfg(any(target_os = "macos", windows))]
    if let Some(buffer) = buffer {
        let content = Rect { x: 0.0, y: 0.0, width: w as f64, height: h as f64 };
        hub.give(Taken { buffer, ns: now_ns() as i64, size, content });
    }
}

fn person(w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![0u8; w * h * 4];
    let (cx, k) = (w as f32 / 2.0, h as f32 / 720.0);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = ((x as f32 - cx) / k, y as f32 / k);
            let round = |mx: f32, my: f32, rx: f32, ry: f32| ((dx - mx) / rx).powi(2) + ((dy - my) / ry).powi(2) < 1.0;
            let c = if round(-48.0, 300.0, 9.0, 11.0) || round(48.0, 300.0, 9.0, 11.0) {
                [40, 30, 30]
            } else if round(0.0, 372.0, 40.0, 12.0) && dy > 372.0 {
                [150, 80, 70]
            } else if round(0.0, 210.0, 142.0, 110.0) && dy < 235.0 {
                [52, 38, 40]
            } else if round(0.0, 310.0, 128.0, 160.0) || (dx.abs() < 46.0 && dy > 420.0 && dy < 540.0) {
                [226, 170, 136]
            } else if round(0.0, 760.0, 300.0, 270.0) {
                [47, 118, 140]
            } else {
                let t = dy / 720.0;
                [(70.0 - 20.0 * t) as u8, (58.0 - 14.0 * t) as u8, (84.0 - 18.0 * t) as u8]
            };
            px[(y * w + x) * 4..][..4].copy_from_slice(&[c[2], c[1], c[0], 255]);
        }
    }
    px
}

/// Gives a recording made-up pictures and sounds in place of everything of the person's.
pub fn feed(setup: &mut Setup) {
    // (never captured: only a display that's there keeps the recorder from thinking it was unplugged)
    if let Some(d) = lightair_capture::screen::displays().into_iter().find(|d| d.main) {
        setup.target = lightair_capture::screen::Target::Display(d.uuid);
    }
    let hub = Arc::new(Hub::default());
    let weak = Arc::downgrade(&hub);
    std::thread::spawn(move || {
        // (`LIGHTAIR_CHECK_FILM=3024x1964`: another size)
        let size = std::env::var("LIGHTAIR_CHECK_FILM").ok();
        let size = size.and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))));
        let (w, h): (usize, usize) = size.unwrap_or((1800, 1200));
        let began = Instant::now();
        let mut px = page(w, h);
        for n in 1u32.. {
            let Some(hub) = weak.upgrade() else { break };
            // the frame's number as bits along the top
            for bit in 0..20usize {
                let v = if n >> bit & 1 == 1 { 255 } else { 0 };
                for y in 0..24 {
                    px[(y * w + bit * 24) * 4..][..96].fill(v);
                }
            }
            give(&hub, &px, (w, h));
            drop(hub);
            std::thread::sleep((Duration::from_secs(1) * n / 60).saturating_sub(began.elapsed()));
        }
    });
    setup.fed_screen = Some(hub);
    if setup.mic.is_some() {
        let (into, fed) = sound_feed();
        tone(into, 440.0, 1);
        setup.mic = Some(Mic(SoundFrom::Fed(fed)));
    }
    if std::mem::take(&mut setup.system_sound) {
        let (into, fed) = sound_feed();
        tone(into, 880.0, 2);
        setup.fed_system_sound = Some(SoundFrom::Fed(fed));
    }
}

/// What the made-up screen shows: a page of colours, a chart and a list.
fn page(w: usize, h: usize) -> Vec<u8> {
    let mut px = vec![255u8; w * h * 4];
    let mut fill = |x: usize, y: usize, bw: usize, bh: usize, c: u32| {
        for row in y..(y + bh).min(h) {
            for p in px[(row * w + x) * 4..(row * w + (x + bw).min(w)) * 4].as_chunks_mut::<4>().0 {
                *p = [c as u8, (c >> 8) as u8, (c >> 16) as u8, 255];
            }
        }
    };
    fill(0, 0, w, h, 0xF6F7FB);
    fill(0, 0, w, 90, 0xE2E4EE);
    fill(0, 90, 330, h - 90, 0xEDEFF6);
    for (i, k) in [180, 140, 205, 155, 125].into_iter().enumerate() {
        fill(56, 180 + 86 * i, k, 26, if i == 1 { 0x5B6CF0 } else { 0xB9BED2 });
    }
    for (i, c) in [0x5B6CF0, 0x18A999, 0xF2994A, 0xE4577B].into_iter().enumerate() {
        fill(400 + 240 * i, 250, 210, 125, c);
    }
    fill(530, 430, 270, 92, 0x20243C);
    for (i, c) in [0x18A999, 0xF2994A, 0xE4577B].into_iter().enumerate() {
        let y = 590 + 172 * i;
        fill(400, y, 930, 140, 0xFFFFFF);
        fill(440, y + 40, 60, 60, c);
        fill(540, y + 38, 360, 26, 0x8F95AC);
        fill(540, y + 78, 550, 26, 0xC6CADA);
    }
    fill(1410, 160, 330, 390, 0xFFFFFF);
    for (i, k) in [110, 180, 150, 260, 210].into_iter().enumerate() {
        fill(1455 + 52 * i, 510 - k, 36, k, 0x8190F4);
    }
    px
}

fn tone(mut into: SoundFeed, hz: f64, channels: usize) {
    std::thread::spawn(move || {
        let began = now_ns();
        let block = 480usize;
        let until = Instant::now() + Duration::from_secs(300);
        for n in 0u64.. {
            if Instant::now() > until {
                break;
            }
            let from = n * block as u64;
            let out: Vec<f32> = (0..block)
                .flat_map(|i| {
                    let t = (from + i as u64) as f64 / 48_000.0;
                    std::iter::repeat_n(((t * hz * std::f64::consts::TAU).sin() * 0.2) as f32, channels)
                })
                .collect();
            let at = began + from * 1_000_000_000 / 48_000;
            std::thread::sleep(Duration::from_nanos((at + 10_000_000).saturating_sub(now_ns())));
            into.push(&out, channels as u32, 48_000, at as i64);
        }
    });
}

// ---------------------------------------------------------------- the window

/// The made-up desktop with the pieces on it.
struct Stage {
    quick: Entity<Quick>,
    pieces: Vec<(Placed, AnyView)>,
    icons: HashMap<Look, (Arc<RenderImage>, f32, f32)>,
    focus: FocusHandle,
}

/// Shows the pieces on the stage, when there's one.
pub fn stage(wanted: &[Placed], quick: &Entity<Quick>, cx: &mut App) -> bool {
    let Some(view) = STAGE.with_borrow(|s| s.as_ref().map(|s| s.view.clone())) else { return false };
    let mut old = view.update(cx, |s, _| std::mem::take(&mut s.pieces));
    let mut pieces: Vec<(Placed, AnyView)> = Vec::new();
    for w in wanted {
        let known = old.iter().position(|(p, _)| p.piece == w.piece).map(|n| old.swap_remove(n).1);
        pieces.push((*w, known.unwrap_or_else(|| surfaces::view(w.piece, quick, cx))));
    }
    pieces.sort_by_key(|(p, _)| p.piece);
    view.update(cx, |s, cx| {
        s.pieces = pieces;
        cx.notify();
    });
    true
}

fn block(f: Frame, colour: u32, round: f32) -> Div {
    div()
        .absolute()
        .left(px(f.x as f32))
        .top(px(f.y as f32))
        .w(px(f.w as f32))
        .h(px(f.h as f32))
        .rounded(px(round))
        .bg(rgb(colour))
}

impl Stage {
    fn wall(&self, s: &Screen, main: bool) -> Div {
        let f = s.frame;
        let hill = |up: f64, colour: u32| {
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let at = |x: f32, y: f32| point(b.left() + b.size.width * x, b.top() + b.size.height * y);
                    let mut p = PathBuilder::fill();
                    p.move_to(at(0., 1. - up as f32));
                    p.cubic_bezier_to(
                        at(1., 1. - up as f32 - 0.08),
                        at(0.33, 0.5 - up as f32),
                        at(0.66, 1.45 - up as f32),
                    );
                    p.line_to(at(1., 1.));
                    p.line_to(at(0., 1.));
                    p.close();
                    if let Ok(p) = p.build() {
                        window.paint_path(p, rgb(colour));
                    }
                },
            )
            .absolute()
            .inset_0()
        };
        let wall = div()
            .absolute()
            .left(px(f.x as f32))
            .top(px(f.y as f32))
            .w(px(f.w as f32))
            .h(px(f.h as f32))
            .overflow_hidden()
            .bg(linear_gradient(180., linear_color_stop(rgb(0x23405C), 0.), linear_color_stop(rgb(0x8B8F92), 1.)))
            .child(hill(0.26, 0x2C4E5E))
            .child(hill(0.12, 0x1C3543));
        if !main {
            return wall;
        }
        let dock_w = 6. * 34. + 5. * 8. + 20.;
        wall.child(
            div()
                .absolute()
                .left(px((f.w as f32 - dock_w) / 2.))
                .top(px(f.h as f32 - 54.))
                .w(px(dock_w))
                .h(px(48.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(15.))
                .bg(rgba(0xFFFFFF42))
                .children(
                    [0x5B6CF0, 0x18A999, 0xF2994A, 0xE4577B, 0x8E7BE0, 0xF0F2F7]
                        .map(|c| div().size(px(34.)).rounded(px(9.)).bg(rgb(c))),
                ),
        )
    }

    fn window(&self, w: &Win) -> Div {
        let f = w.frame;
        let base = block(f, 0xFFFFFF, 9.).overflow_hidden().shadow(look::shadow());
        let bar = |x: f32, y: f32, w: f32, c: u32| block(Frame::new(x as f64, y as f64, w as f64, 7.), c, 3.5);
        if w.app != "Swatches" {
            let lines = [0.8, 0.62, 0.9, 0.48, 0.74, 0.58, 0.84];
            let top = block(Frame::new(0., 0., f.w, 26.), 0xEFE8D3, 0.).rounded_t(px(9.));
            return base.bg(rgb(0xFBF7EA)).child(top).children(
                lines
                    .into_iter()
                    .enumerate()
                    .map(|(i, k)| bar(14., 44. + 21. * i as f32, (f.w as f32 - 28.) * k, 0xC9C3B2)),
            );
        }
        let mut out = base
            .bg(rgb(0xF6F7FB))
            .child(block(Frame::new(0., 0., f.w, 24.), 0xE2E4EE, 0.).rounded_t(px(9.)))
            .child(block(Frame::new(0., 24., 84., f.h - 24.), 0xEDEFF6, 0.).rounded_bl(px(9.)));
        for (i, c) in [0xE4577B, 0xF2C14A, 0x3FC06A].into_iter().enumerate() {
            out = out.child(block(Frame::new(11. + 12. * i as f64, 9., 7., 7.), c, 3.5));
        }
        for (i, k) in [46., 36., 52., 40., 32.].into_iter().enumerate() {
            out = out.child(bar(14., 46. + 22. * i as f32, k, if i == 1 { 0x5B6CF0 } else { 0xB9BED2 }));
        }
        for (i, c) in [0x5B6CF0, 0x18A999, 0xF2994A, 0xE4577B].into_iter().enumerate() {
            out = out.child(block(Frame::new(102. + 62. * i as f64, 66., 54., 32.), c, 5.));
        }
        out = out.child(block(Frame::new(136., 112., 70., 24.), 0x20243C, 5.));
        for i in 0..3 {
            let y = 154. + 44. * i as f64;
            let c = [0x18A999, 0xF2994A, 0xE4577B][i];
            out = out
                .child(block(Frame::new(102., y, 238., 36.), 0xFFFFFF, 5.))
                .child(block(Frame::new(112., y + 10., 16., 16.), c, 8.))
                .child(bar(138., y as f32 + 10., 92., 0x8F95AC))
                .child(bar(138., y as f32 + 20., 140., 0xC6CADA));
        }
        out = out.child(block(Frame::new(362., 40., 94., 100.), 0xFFFFFF, 5.));
        for (i, k) in [28., 46., 38., 66., 54.].into_iter().enumerate() {
            out = out.child(block(Frame::new(374. + 15. * i as f64, 130. - k, 10., k), 0x8190F4, 2.));
        }
        out
    }

    /// The made-up menu bar, with the icon as the system's would show it.
    fn menu_bar(&mut self, look: Look, w: f32) -> Div {
        #[cfg(target_os = "macos")]
        let picture = || lightair_platform::status_item::menu_bar_picture(look, true, 2.0);
        // (Windows': by the clock, not up here, but it's the icon that's looked at)
        #[cfg(not(target_os = "macos"))]
        let picture = || Some((32, 32, lightair_platform::status_item::tray_picture(look, false, 32)));
        if !self.icons.contains_key(&look)
            && let Some((pw, ph, mut rgba)) = picture()
        {
            rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
            if let Some(i) = image(rgba, pw as u32, ph as u32) {
                self.icons.insert(look, (i, pw as f32 / 2., ph as f32 / 2.));
            }
        }
        let words = ["File", "Edit", "View"];
        let mut row = div()
            .absolute()
            .left_0()
            .top_0()
            .w(px(w))
            .h(px(MENU_BAR as f32))
            .flex()
            .items_center()
            .gap(px(15.))
            .px(px(14.))
            .bg(rgba(0x121C26C7))
            .text_size(px(12.5))
            .text_color(look::white())
            .child(div().font_weight(FontWeight::BOLD).child("Swatches"))
            .children(words)
            .child(div().flex_1());
        if icon_reads() || look.state == State::Ready {
            row = row.children(
                self.icons
                    .get(&look)
                    .map(|(i, w, h)| img(ImageSource::Render(i.clone())).flex_none().w(px(*w)).h(px(*h))),
            );
        }
        row.child(look::icon("wifi", 15., look::white())).child("Tue 9:41")
    }
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let q = self.quick.read(cx);
        let made = q.desk.made.clone().unwrap_or_default();
        let look = q.icon_look();
        let mut out = look::piece(cx).bg(rgb(0x0B0B0C)).track_focus(&self.focus).on_key_down(cx.listener(
            |this, e: &KeyDownEvent, _, cx| {
                this.quick.update(cx, |q, cx| q.key(&e.keystroke, cx));
            },
        ));
        for (n, s) in made.screens.iter().enumerate() {
            out = out.child(self.wall(s, n == 0));
        }
        for w in made.windows.iter().rev().filter(|w| !w.hidden) {
            out = out.child(self.window(w));
        }
        out = out.child(self.menu_bar(look, SIZE.0 as f32));
        for (p, view) in &self.pieces {
            let f = p.frame;
            let mut style = StyleRefinement::default();
            style.size.width = Some(relative(1.).into());
            style.size.height = Some(relative(1.).into());
            // (overlays take the pointer over what's under them, but for the ones it goes through)
            let place = div().absolute().left(px(f.x as f32)).top(px(f.y as f32)).w(px(f.w as f32)).h(px(f.h as f32));
            let through = matches!(p.piece, Piece::Level | Piece::Count);
            let place = if through { place } else { place.occlude() };
            out = out.child(place.child(view.clone().cached(style)));
        }
        out
    }
}

// ---------------------------------------------------------------- the commands

fn numbers(text: &str) -> Vec<f32> {
    text.split([',', '>', ' ']).filter_map(|n| n.trim().parse().ok()).collect()
}

fn send(window: AnyWindowHandle, events: Vec<PlatformInput>, cx: &mut App) {
    cx.spawn(async move |cx| {
        for e in events {
            let _ = window.update(cx, |_, window, cx| {
                window.dispatch_event(e, cx);
            });
            cx.background_executor().timer(Duration::from_millis(16)).await;
        }
    })
    .detach();
}

fn moved(x: f32, y: f32, held: bool) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: held.then_some(MouseButton::Left),
        modifiers: Modifiers::default(),
    })
}

fn button(x: f32, y: f32, button: MouseButton, down: bool) -> PlatformInput {
    let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
    if down {
        PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false })
    } else {
        PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 })
    }
}

fn open_stage(how: &str, q: &Entity<Quick>, cx: &mut App) {
    q.update(cx, |q, _| {
        q.desk.made = Some(desktop(how));
        q.kept = Kept { zooms_asked: true, ..Kept::default() };
        q.connected = Some(devices());
        let yes = Permission::Allowed;
        q.allowed = Allowed { screen: yes, camera: yes, mic: yes, sound: yes, input: yes };
    });
    if STAGE.with_borrow(|s| s.is_some()) {
        return;
    }
    let options = WindowOptions {
        focus: false,
        show: true,
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(40.), px(60.)),
            size: size(px(SIZE.0 as f32), px(SIZE.1 as f32)),
        })),
        titlebar: None,
        inactive_frame_interval: None,
        ..Default::default()
    };
    let quick = q.clone();
    let mut view = None;
    let opened = cx.open_window(options, |window, cx| {
        let v = cx.new(|cx| Stage { quick, pieces: Vec::new(), icons: HashMap::new(), focus: cx.focus_handle() });
        let focus = v.read(cx).focus.clone();
        window.focus(&focus, cx);
        view = Some(v.clone());
        v
    });
    if let (Ok(w), Some(view)) = (opened, view) {
        // (behind the others until it's looked at)
        let _ = w.update(cx, |_, window, _| order(window, false));
        STAGE.set(Some(OnStage { window: w.into(), view }));
    }
}

/// In front without the keyboard, or behind.
#[cfg(target_os = "macos")]
fn order(window: &Window, front: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(RawWindowHandle::AppKit(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else { return };
    let view = h.ns_view.as_ptr() as *mut AnyObject;
    unsafe {
        let ns: *mut AnyObject = msg_send![view, window];
        if ns.is_null() {
            return;
        }
        let number: isize = msg_send![ns, windowNumber];
        tracing::info!(number, "CHECK quick window");
        if front {
            let _: () = msg_send![ns, orderFrontRegardless];
        } else {
            let _: () = msg_send![ns, orderBack: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn order(_: &Window, _: bool) {}

/// One `quick …` command of the check driver.
pub fn command(line: &str, cx: &mut App) {
    let Some(q) = global(cx) else { return };
    let (what, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
    let n = numbers(rest);
    let window = STAGE.with_borrow(|s| s.as_ref().map(|s| s.window));
    match (what, &n[..]) {
        ("stage", _) => open_stage(rest, &q, cx),
        ("click", _) => q.update(cx, |q, cx| q.click(cx)),
        ("raise" | "lower", _) => {
            if let Some(w) = window {
                let _ = w.update(cx, |_, window, _| {
                    order(window, what == "raise");
                    window.refresh();
                });
            }
        }
        ("move", &[x, y]) => {
            if let Some(w) = window {
                send(w, vec![moved(x, y, false)], cx);
            }
        }
        ("press", &[x, y]) => {
            if let Some(w) = window {
                let left = MouseButton::Left;
                send(w, vec![moved(x, y, false), button(x, y, left, true), button(x, y, left, false)], cx);
            }
        }
        ("right", &[x, y]) => {
            if let Some(w) = window {
                let right = MouseButton::Right;
                send(w, vec![moved(x, y, false), button(x, y, right, true), button(x, y, right, false)], cx);
            }
        }
        // (`hold` after it: the button stays down)
        ("drag", &[x0, y0, x1, y1]) => {
            if let Some(w) = window {
                let left = MouseButton::Left;
                let mut all = vec![moved(x0, y0, false), button(x0, y0, left, true)];
                all.extend((1..=10).map(|i| {
                    let t = i as f32 / 10.;
                    moved(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, true)
                }));
                if !rest.ends_with("hold") {
                    all.push(button(x1, y1, left, false));
                }
                send(w, all, cx);
            }
        }
        ("key", _) => {
            if let (Some(w), Ok(k)) = (window, Keystroke::parse(Box::leak(rest.to_string().into_boxed_str()))) {
                cx.spawn(async move |cx| {
                    let _ = w.update(cx, |_, window, cx| window.dispatch_keystroke(k, cx));
                })
                .detach();
            }
        }
        ("allow", _) => {
            let (which, how) = rest.split_once(' ').unwrap_or((rest, "yes"));
            let state = match how {
                "no" => Permission::Denied,
                "ask" => Permission::NotAsked,
                _ => Permission::Allowed,
            };
            q.update(cx, |q, cx| {
                let a = &mut q.allowed;
                match which {
                    "camera" => a.camera = state,
                    "mic" => a.mic = state,
                    "sound" => a.sound = state,
                    "input" => a.input = state,
                    _ => a.screen = state,
                }
                // (as the next look at them would find)
                q.open_eye(cx);
                q.open_ears();
                q.redraw_all(cx);
                q.sync(cx);
            });
        }
        ("setup", _) => q.update(cx, |q, _| {
            let mut kept = serde_json::to_value(&q.kept).unwrap_or_default();
            for (k, v) in
                serde_json::from_str::<serde_json::Value>(rest).ok().iter().flat_map(|p| p.as_object()).flatten()
            {
                kept[k] = v.clone();
            }
            match serde_json::from_value(kept) {
                Ok(kept) => q.kept = kept,
                Err(e) => tracing::warn!(%e, "CHECK quick setup"),
            }
        }),
        ("live", _) => q.update(cx, |q, cx| {
            q.live = rest == "on";
            super::make::live(q.live);
            q.sync(cx);
        }),
        ("icon", _) => READS.set(rest != "hidden"),
        ("take-away", _) => q.update(cx, |q, cx| {
            let pointed = q.window.as_ref().map(|w| w.id);
            match rest {
                "mic" => {
                    let on = q.kept.mic.as_ref().map(|m| m.id.clone());
                    q.connected.iter_mut().for_each(|c| c.mics.retain(|m| Some(&m.id) != on.as_ref()));
                    q.open_ears();
                }
                "camera" => {
                    let on = q.kept.camera.as_ref().map(|m| m.id.clone());
                    q.connected.iter_mut().for_each(|c| c.cameras.retain(|m| Some(&m.id) != on.as_ref()));
                    q.open_eye(cx);
                }
                "display" => q.desk.made.iter_mut().for_each(|m| m.screens.truncate(1)),
                _ => q.desk.made.iter_mut().for_each(|m| m.windows.retain(|w| Some(w.id) != pointed)),
            }
            q.redraw_all(cx);
            q.sync(cx);
        }),
        ("move-window", &[dx, dy]) => q.update(cx, |q, _| {
            let pointed = q.window.as_ref().map(|w| w.id);
            for w in q.desk.made.iter_mut().flat_map(|m| &mut m.windows).filter(|w| Some(w.id) == pointed) {
                w.frame.x += dx as f64;
                w.frame.y += dy as f64;
            }
        }),
        ("pick", &[id]) => q.update(cx, |q, cx| q.picked(id as u32, cx)),
        // `finish <folder>[ | <why>]`: as if the recording in it had just ended (`full`, `gone`)
        ("finish", _) => {
            let (folder, why) = rest.split_once(" | ").unwrap_or((rest, ""));
            let folder = std::path::PathBuf::from(folder);
            let take = std::fs::read(folder.join("take.json")).ok();
            let take: serde_json::Value = take.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            let f = lightair_host::quick_take::Finished {
                folder,
                duration_ms: take["duration_ms"].as_u64().unwrap_or(0),
                started_ms: take["started_ms"].as_i64().unwrap_or(0),
                why: match why {
                    "full" => lightair_host::quick_take::Ended::DiskFull,
                    "gone" => lightair_host::quick_take::Ended::DisplayGone,
                    _ => lightair_host::quick_take::Ended::Asked,
                },
            };
            q.update(cx, |q, cx| q.after(f, cx));
        }
        ("last", _) => q.update(cx, |q, cx| q.show_last(cx)),
        // `card <copy|open|find|edit|drag>`: a button of the newest card, `drag` its picture held
        ("card", _) => q.update(cx, |q, cx| {
            let Some(id) = q.cards.last().map(|c| c.id) else { return };
            match rest {
                "copy" => q.want(id, super::card::Want::Copy, cx),
                "open" => q.want(id, super::card::Want::Open, cx),
                "find" => q.want(id, super::card::Want::Find, cx),
                "drop" => q.drag_over(id, cx),
                "again" => q.try_again(id, cx),
                _ => q.edit(id, cx),
            }
        }),
        ("rows", _) => {
            let rows: Vec<String> = q
                .read(cx)
                .icon_rows()
                .into_iter()
                .map(|r| match r {
                    Row::Separator => "—".into(),
                    Row::Item(i) => {
                        let (check, off) = (if i.checked { "✓ " } else { "" }, if i.enabled { "" } else { " (off)" });
                        format!("{check}{} {}{off}", i.title, i.shortcut).trim_end().to_string()
                    }
                })
                .collect();
            tracing::info!(look = ?q.read(cx).icon_look(), ?rows, "CHECK quick icon");
        }
        ("state", _) => {
            let q = q.read(cx);
            let take = q.take.as_ref().map(|t| t.status());
            let pieces: Vec<Piece> = q.wanted().iter().map(|p| p.piece).collect();
            tracing::info!(phase = ?q.phase, target = ?q.target(), mic = ?q.mic(), camera = ?q.camera(), sound = q.sound_on(), menu = ?q.menu, ask = ?q.ask, ?pieces, notice = ?q.notice.as_ref().map(|n| (&n.title, &n.detail)), cards = ?q.cards_state(), kept = ?q.kept, ?take, "CHECK quick state");
        }
        ("drawn", _) => tracing::info!(drawn = ?surfaces::take_drawn(), "CHECK quick drawn"),
        ("close-main", _) => {
            home::close(cx);
        }
        ("show-main", _) => home::show(cx),
        ("windows-cost", _) => windows_cost(&q, cx),
        #[cfg(target_os = "macos")]
        ("windows-far", _) => windows_far(&q, cx),
        _ => tracing::warn!(line, "CHECK quick: no such command"),
    }
}

/// The time the pieces' own windows take to be made and first drawn, as they are for real. They're never
/// shown.
fn windows_cost(q: &Entity<Quick>, cx: &mut App) {
    let wanted = q.read(cx).wanted();
    let began = Instant::now();
    let mut each = Vec::new();
    let mut made = Vec::new();
    for w in wanted {
        let at = Instant::now();
        made.extend(surfaces::open_unseen(w, q, cx));
        each.push((w.piece, at.elapsed().as_micros() as u64));
    }
    tracing::info!(us = began.elapsed().as_micros() as u64, ?each, "CHECK quick windows made and first drawn");
    for w in made {
        let _ = w.update(cx, |_, window, _| window.remove_window());
    }
}

/// The pieces' windows made overlays, shown, moved and closed as they are for real, but far off every
/// display, clear and with clicks going through (`surfaces::open_far`): what became of each is logged.
#[cfg(target_os = "macos")]
fn windows_far(q: &Entity<Quick>, cx: &mut App) {
    let made: Vec<(Placed, AnyWindowHandle)> =
        q.read(cx).wanted().into_iter().filter_map(|w| Some((w, surfaces::open_far(w, q, cx)?))).collect();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(400)).await;
        for (w, window) in made {
            let is = window.update(cx, |_, window, _| {
                let b = window.bounds();
                let size = (f32::from(b.size.width), f32::from(b.size.height));
                window.remove_window();
                (f32::from(b.origin.x), f32::from(b.origin.y), size, window.is_window_active())
            });
            tracing::info!(piece = ?w.piece, asked = ?(w.frame.w, w.frame.h), ?is, "CHECK quick overlay");
        }
    })
    .detach();
}
