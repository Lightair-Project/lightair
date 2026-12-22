//! Quick Record (docs/plans/quick-record.md): the screen, a window or an area recorded from the
//! icon in the menu bar or by the clock, without Lightair's window. It has its own recorder
//! (`lightair_host::quick_take`): the show, its scenes, the mixer and the canvas are neither read nor
//! changed, live or not.
//!
//! [`Quick`] is what's going on; each thing drawn is a piece ([`surfaces::Piece`]) with a view of its
//! own that reads it. The parts:
//! - `kept`: what's remembered; `desk`: displays and windows; `inputs`: camera and microphones.
//! - `pick`: choosing what to record (its drawing: `shade`); `bar`, `menu`, `bubble`, `cards`, `pill`.
//! - `take`: countdown, recording, pausing, ending; `after`: where a finished recording goes.
//! - `style`: the finished look; `make`: the video, in the background; `card`: the finished recording.
//! - `home`: Lightair's own window, which hides instead of closing; `icon`: the icon and its menu.
//! - `check`: all of it in one window of a test copy, on a made-up desktop.

mod after;
mod bar;
mod bubble;
mod card;
mod cards;
#[cfg(feature = "test-hooks")]
pub mod check;
mod desk;
pub mod home;
mod icon;
mod inputs;
mod kept;
mod look;
mod make;
mod menu;
mod pick;
mod pill;
mod shade;
mod style;
mod surfaces;
mod take;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_host::quick_take::QuickTake;
use lightair_platform::overlay::Frame;

use crate::permissions::State as Permission;
use desk::{Desk, Win};
use kept::{Device, Kept, Kind};
use surfaces::{Piece, Placed, Redraw};

pub use style::{dress_of, edited};
pub use surfaces::is_piece;
pub use take::{busy, settle, stop_now};

/// What's going on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    /// Nothing: a click opens the bar.
    Ready,
    /// The bar is open.
    Bar,
    /// 3, 2, 1, since then.
    Counting(Instant),
    Recording,
    Paused,
    /// Its files are being finished.
    Stopping,
}

/// The card asking for a permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Screen,
    /// The screen's, while live: macOS restarts Lightair for it.
    ScreenLater,
    /// Input Monitoring, for zooms where clicks land.
    Zooms,
}

/// Something said for a few seconds.
#[derive(Debug, Clone)]
pub struct Notice {
    pub title: String,
    pub detail: Option<String>,
    /// It opens the Library.
    pub show: bool,
    pub warn: bool,
    /// Beside the icon instead of at the bottom left.
    by_icon: bool,
    id: u64,
}

/// Something in the bar that lists open over, or that's drawn over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Anchor {
    Display,
    Window,
    Area,
    Camera,
    Mic,
    Sound,
    Record,
    Level,
}

/// What each permission says now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Allowed {
    pub screen: Permission,
    pub camera: Permission,
    pub mic: Permission,
    pub sound: Permission,
    pub input: Permission,
}

impl Allowed {
    fn unknown() -> Allowed {
        let not = Permission::NotNow;
        Allowed { screen: not, camera: not, mic: not, sound: not, input: not }
    }

    /// One, by its key in `permissions`.
    fn of(&self, key: &str) -> Permission {
        match key {
            "screen" => self.screen,
            "camera" => self.camera,
            "microphone" => self.mic,
            "audio" => self.sound,
            _ => self.input,
        }
    }

    fn now() -> Allowed {
        let state = crate::permissions::state;
        Allowed {
            screen: state("screen"),
            camera: state("camera"),
            mic: state("microphone"),
            sound: state("audio"),
            input: state("input"),
        }
    }
}

pub struct Quick {
    pub phase: Phase,
    pub kept: Kept,
    pub desk: Desk,
    pub allowed: Allowed,
    /// The display the bar is on.
    on: usize,
    /// The display the pointer was last on.
    pointed: usize,
    /// The display, window and area chosen.
    display: usize,
    pub window: Option<Win>,
    /// The window was clicked: pointing at another doesn't change it.
    pinned: bool,
    /// An area and its display, in the desktop's units.
    pub area: Option<(usize, Frame)>,
    pub lit: pick::Lit,
    grab: Option<pick::Grab>,
    trail: pick::Trail,
    /// The windows there are, for the list.
    pub windows: Vec<Win>,
    pub connected: Option<inputs::Connected>,
    eye: Option<inputs::Eye>,
    /// The camera being opened.
    opening: Option<String>,
    /// The camera's newest picture, and when it was taken.
    pub face: Option<(i64, Arc<RenderImage>)>,
    pub bubble_hot: bool,
    /// The pointer left the camera then: its buttons go a moment later.
    hover_ends: Option<Instant>,
    /// The camera going into a corner: from where, and how far along.
    slide: Option<((f64, f64), crate::ui::motion::Eased)>,
    ears: Vec<inputs::Ear>,
    pub menu: Option<menu::Menu>,
    /// The row the keys are on.
    pub row: Option<usize>,
    pub ask: Option<Ask>,
    /// macOS is asking for this now: the dimming is away, so its question can be seen.
    prompting: Option<(&'static str, Instant)>,
    pub notice: Option<Notice>,
    said: u64,
    /// The finished recordings shown, or with something asked of them; the newest last.
    cards: Vec<card::Card>,
    /// They're being looked after.
    minding: bool,
    /// Where the bar's parts are in its window.
    pub anchors: Rc<RefCell<HashMap<Anchor, Bounds<Pixels>>>>,
    take: Option<Arc<QuickTake>>,
    /// What's being recorded, for a restart and for the camera's place.
    pub seconds: u64,
    warned: usize,
    /// Its display, for what's said after.
    recorded_on: usize,
    /// Whether the icon can be read, as last seen, and for how many looks it has said otherwise.
    readable: (bool, u8),
    pub pill: pill::PillState,
    ticking: bool,
    /// When what changes by itself was last looked at.
    looked: Instant,
    moving: bool,
    pub live: bool,
    /// When the bar was asked for: how long it took is logged as it first draws.
    pub asked_at: Option<Instant>,
}

struct Global(Entity<Quick>);
impl gpui_kit::Global for Global {}

/// A copy started for a check stays off the person's screen.
fn may_use_screen() -> bool {
    crate::secrets::open_hook().is_none()
}

fn global(cx: &App) -> Option<Entity<Quick>> {
    cx.try_global::<Global>().map(|g| g.0.clone())
}

/// Once, as Lightair's window opens.
pub fn start(cx: &mut App) {
    surfaces::start(cx);
    let quick = cx.new(Quick::new);
    cx.set_global(Global(quick.clone()));
    if may_use_screen() {
        icon::put(&quick, cx);
    }
    quick.update(cx, |q, cx| {
        q.watch(cx);
        q.carry_on(cx);
    });
}

/// Its shortcut was pressed (in any app): what a click on the icon does.
pub fn shortcut(cx: &mut App) {
    if let Some(q) = global(cx) {
        q.update(cx, |q, cx| q.click(cx));
    }
}

impl Quick {
    fn new(_: &mut Context<Quick>) -> Quick {
        Quick {
            phase: Phase::Ready,
            kept: Kept::load(),
            desk: Desk::new(),
            // (asked as the bar opens: the first answer can take a moment)
            allowed: Allowed::unknown(),
            on: 0,
            pointed: 0,
            display: 0,
            window: None,
            pinned: false,
            area: None,
            lit: Default::default(),
            grab: None,
            trail: Default::default(),
            windows: Vec::new(),
            connected: None,
            eye: None,
            opening: None,
            face: None,
            bubble_hot: false,
            hover_ends: None,
            slide: None,
            ears: Vec::new(),
            menu: None,
            row: None,
            ask: None,
            prompting: None,
            notice: None,
            said: 0,
            cards: Vec::new(),
            minding: false,
            anchors: Default::default(),
            take: None,
            seconds: 0,
            warned: 0,
            recorded_on: 0,
            readable: (false, 0),
            pill: Default::default(),
            ticking: false,
            looked: Instant::now(),
            moving: false,
            live: false,
            asked_at: None,
        }
    }

    /// Looks, once a second and drawing nothing, at what the icon shows besides a recording, and
    /// brings the bar back after macOS restarted Lightair for a permission.
    fn watch(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let alive = this.update(cx, |q, cx| {
                    let live = lightair_host::outputs::runtime().any_stream_running();
                    if q.desk.made.is_none() && live != q.live {
                        q.live = live;
                        make::live(live);
                        q.show_icon(cx);
                    }
                    q.after_videos(cx);
                    if q.phase == Phase::Ready && q.kept.come_back.is_some() {
                        q.come_back(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        })
        .detach();
    }

    /// What was still to be made when Lightair quit is, a moment after it started.
    fn carry_on(&mut self, cx: &mut Context<Self>) {
        if self.kept.pending.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            let Ok(pending) = this.update(cx, |q, _| q.kept.pending.clone()) else { return };
            let left = pending.clone();
            let jobs = cx.background_executor().spawn(async move { make::carry_on(&pending) }).await;
            let _ = this.update(cx, |q, _| {
                q.kept.pending.retain(|f| !left.contains(f) || jobs.iter().any(|j| j.folder == *f));
                q.kept.save();
            });
        })
        .detach();
    }

    /// The bar was left for System Settings: it comes back once the permission is there.
    fn come_back(&mut self, cx: &mut Context<Self>) {
        const WAIT: i64 = 15 * 60;
        let now = chrono::Utc::now().timestamp();
        let Some((what, at)) = self.kept.come_back.clone() else { return };
        if now - at > WAIT || at > now {
            self.kept.come_back = None;
            self.kept.save();
            return;
        }
        self.allowed = self.asked_allowed();
        if self.allowed.of(&what) == Permission::Allowed {
            self.kept.come_back = None;
            self.kept.save();
            self.open(cx);
        }
    }

    /// The permissions as they are now (made up in a check).
    fn asked_allowed(&self) -> Allowed {
        if self.desk.made.is_some() { self.allowed } else { Allowed::now() }
    }

    /// Draws these pieces again.
    fn redraw(&self, pieces: &[Piece], cx: &mut Context<Self>) {
        cx.emit(Redraw(pieces.iter().fold(0, |bits, p| bits | p.bit())));
    }

    fn redraw_all(&self, cx: &mut Context<Self>) {
        cx.emit(Redraw(u16::MAX));
    }

    /// Puts the pieces where [`Self::wanted`] says.
    fn sync(&self, cx: &mut Context<Self>) {
        let me = cx.entity();
        cx.defer(move |cx| surfaces::sync(&me, cx));
    }

    // ------------------------------------------------------------ opening and closing

    /// What a click on the icon does.
    pub fn click(&mut self, cx: &mut Context<Self>) {
        match self.phase {
            Phase::Ready => self.open(cx),
            Phase::Bar => self.close(cx),
            Phase::Counting(_) => self.cancel(cx),
            Phase::Recording | Phase::Paused => self.stop(cx),
            Phase::Stopping => {}
        }
    }

    /// Opens the bar with the last setup.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Ready {
            return;
        }
        self.asked_at = Some(Instant::now());
        self.notice = None;
        self.allowed = self.asked_allowed();
        self.phase = Phase::Bar;
        self.menu = None;
        self.ask = match (self.allowed.screen == Permission::Allowed, self.live) {
            (true, _) => None,
            (false, false) => Some(Ask::Screen),
            (false, true) => Some(Ask::ScreenLater),
        };
        self.desk.look();
        self.pointed = self.desk.at(self.desk.pointer());
        self.on = self.pointed;
        self.begin_picking(cx);
        self.look_for_devices(cx);
        self.open_eye(cx);
        self.open_ears();
        self.tick_on(cx);
        self.redraw_all(cx);
        self.sync(cx);
        self.show_icon(cx);
    }

    /// Closes the bar and everything with it.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Ready;
        self.menu = None;
        self.ask = None;
        self.prompting = None;
        self.grab = None;
        self.bubble_hot = false;
        self.let_go();
        self.kept.save();
        self.sync(cx);
        self.show_icon(cx);
    }

    /// The camera and microphones are let go.
    fn let_go(&mut self) {
        self.eye = None;
        self.opening = None;
        self.face = None;
        self.ears.clear();
    }

    /// A key, wherever the keyboard is among the pieces.
    pub fn key(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        match k.key.as_str() {
            "escape" => self.back(cx),
            "enter" if self.menu.is_some() && self.row.is_some() => self.take_row(cx),
            // (the white button of what's asked)
            "enter" if self.phase == Phase::Bar && self.ask.is_some() => match self.ask {
                Some(Ask::Screen) => self.settings("screen", cx),
                Some(Ask::Zooms) => self.settings("input", cx),
                _ => self.close(cx),
            },
            "enter" if self.phase == Phase::Bar && self.menu != Some(menu::Menu::Pill) => self.record(cx),
            "down" => self.step_row(1, cx),
            "up" => self.step_row(-1, cx),
            _ => {}
        }
    }

    /// Esc: one step back.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu(cx);
        } else if self.ask == Some(Ask::Zooms) {
            self.ask = None;
            self.redraw_all(cx);
            self.sync(cx);
        } else {
            match self.phase {
                Phase::Bar => self.close(cx),
                Phase::Counting(_) => self.cancel(cx),
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ looking while it's open

    /// One look at a time at what changes by itself, while anything is going on.
    fn tick_on(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(wait)) = this.update(cx, |q, cx| {
                    // (it may have gone from one thing to another meanwhile: failed, and back to the bar)
                    let soon = Duration::from_millis(30);
                    let next = q.tick(cx).or_else(|| (q.phase != Phase::Ready).then_some(soon));
                    q.ticking = next.is_some();
                    next
                }) else {
                    break;
                };
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        match self.phase {
            Phase::Ready => None,
            Phase::Bar => {
                if self.looked.elapsed() > Duration::from_millis(400) {
                    self.looked = Instant::now();
                    self.look_again(cx);
                }
                // (the microphones' levels, 15 times a second; nothing draws unless a bar changes)
                let heard = self.ears.iter_mut().fold(false, |any, e| e.look() | any);
                if heard {
                    self.redraw(&[Piece::Level, Piece::Menu], cx);
                }
                Some(Duration::from_millis(if self.ears.is_empty() { 250 } else { 66 }))
            }
            _ => self.follow_take(cx),
        }
    }

    /// The bar is open: displays plugged in or out, the chosen window moved or closed, a permission
    /// given.
    fn look_again(&mut self, cx: &mut Context<Self>) {
        if self.desk.look() {
            let pointer = self.desk.pointer();
            self.pointed = self.desk.at(pointer);
            self.on = self.on.min(self.desk.screens.len().saturating_sub(1));
            self.begin_picking(cx);
            self.redraw_all(cx);
            self.sync(cx);
        } else {
            self.follow_window(cx);
        }
        let now = self.asked_allowed();
        if now != self.allowed {
            self.allowed = now;
            if now.screen == Permission::Allowed && matches!(self.ask, Some(Ask::Screen | Ask::ScreenLater)) {
                self.ask = None;
                self.begin_picking(cx);
            }
            self.open_eye(cx);
            self.open_ears();
            self.redraw_all(cx);
            self.sync(cx);
        }
        if let Some((what, since)) = self.prompting {
            let state = self.allowed.of(what);
            if state != Permission::NotAsked || since.elapsed() > Duration::from_secs(120) {
                self.prompting = None;
                if state != Permission::Allowed {
                    match what {
                        "camera" => self.kept.camera = None,
                        "microphone" => self.kept.mic = None,
                        _ => self.kept.sound = false,
                    }
                }
                self.redraw_all(cx);
                self.sync(cx);
            }
        }
    }

    /// macOS is asking for this now: it shows as on meanwhile.
    pub fn is_prompting(&self, what: &str) -> bool {
        self.prompting.is_some_and(|(p, _)| p == what)
    }

    /// Asks macOS for something it hasn't asked about yet.
    fn prompt(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.prompting = Some((what, Instant::now()));
        if self.desk.made.is_none() {
            crate::permissions::ask(what);
        }
        self.redraw_all(cx);
        self.sync(cx);
    }

    /// Opens System Settings at a permission: the bar goes, since it would cover them, and comes back
    /// by itself once it's allowed.
    pub fn settings(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.kept.come_back = Some((what.into(), chrono::Utc::now().timestamp()));
        if what == "input" {
            self.kept.zooms_asked = true;
        }
        self.close(cx);
        if self.desk.made.is_none() {
            crate::permissions::ask(what);
        }
    }

    // ------------------------------------------------------------ camera, microphone, sound

    /// Asks what's connected, on a thread.
    fn look_for_devices(&mut self, cx: &mut Context<Self>) {
        if self.desk.made.is_some() {
            return;
        }
        let found = cx.background_executor().spawn(async { inputs::Connected::look() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |q, cx| {
                if q.connected.as_ref() != Some(&found) {
                    q.connected = Some(found);
                    q.open_eye(cx);
                    q.open_ears();
                    q.redraw(&[Piece::Bar, Piece::Menu], cx);
                    q.sync(cx);
                }
            });
        })
        .detach();
    }

    /// The camera that's on: chosen, allowed and connected.
    pub fn camera(&self) -> Option<&Device> {
        let camera = self.kept.camera.as_ref().filter(|_| self.allowed.camera == Permission::Allowed)?;
        self.connected.as_ref().is_none_or(|c| c.cameras.iter().any(|d| d.id == camera.id)).then_some(camera)
    }

    /// The microphone that's on. One that was unplugged gives way to the system's own.
    pub fn mic(&self) -> Option<Device> {
        let mic = self.kept.mic.as_ref().filter(|_| self.allowed.mic == Permission::Allowed)?;
        let Some(c) = &self.connected else { return Some(mic.clone()) };
        let named = |id: &str| c.mics.iter().find(|d| d.id == id).cloned();
        named(&mic.id).or_else(|| named(c.default_mic.as_deref()?)).or_else(|| c.mics.first().cloned())
    }

    pub fn sound_on(&self) -> bool {
        self.kept.sound && !matches!(self.allowed.sound, Permission::Denied | Permission::NotAsked)
    }

    pub fn pick_camera(&mut self, camera: Option<Device>, cx: &mut Context<Self>) {
        let on = camera.is_some();
        self.kept.camera = camera;
        self.close_menu(cx);
        if on && self.allowed.camera == Permission::NotAsked {
            self.prompt("camera", cx);
        }
        self.open_eye(cx);
        self.redraw(&[Piece::Bar, Piece::Bubble], cx);
        self.sync(cx);
    }

    pub fn pick_mic(&mut self, mic: Option<Device>, cx: &mut Context<Self>) {
        let on = mic.is_some();
        self.kept.mic = mic;
        self.close_menu(cx);
        if on && self.allowed.mic == Permission::NotAsked {
            self.prompt("microphone", cx);
        }
        self.open_ears();
        self.redraw(&[Piece::Bar, Piece::Level], cx);
        self.sync(cx);
    }

    /// System sound was clicked: on or off, asked for the first time, or how to turn it on.
    pub fn toggle_sound(&mut self, cx: &mut Context<Self>) {
        if self.allowed.sound == Permission::Denied {
            return self.open_menu(menu::Menu::Sound, cx);
        }
        self.kept.sound = !self.sound_on();
        if self.menu.is_some() {
            self.close_menu(cx);
        }
        if self.kept.sound && self.allowed.sound == Permission::NotAsked {
            self.prompt("audio", cx);
        }
        self.redraw(&[Piece::Bar], cx);
    }

    /// Opens the camera that's on for its bubble, on a thread, and lets another go.
    fn open_eye(&mut self, cx: &mut Context<Self>) {
        let wanted = self.camera().map(|c| c.id.clone()).filter(|_| self.phase == Phase::Bar);
        if self.eye.as_ref().map(|e| &e.device) != wanted.as_ref() {
            self.eye = None;
            self.face = None;
        }
        let Some(id) = wanted.filter(|id| self.eye.is_none() && self.opening.as_ref() != Some(id)) else {
            return;
        };
        self.opening = Some(id.clone());
        #[cfg(feature = "test-hooks")]
        if self.desk.made.is_some() {
            self.eye = check::eye(&id);
            self.opening = None;
            return self.watch_face(cx);
        }
        let opened = cx.background_executor().spawn({
            let id = id.clone();
            async move { inputs::Eye::open(&id) }
        });
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |q, cx| {
                // (another was chosen meanwhile, or the bar closed)
                if q.opening.as_ref() != Some(&id) {
                    return;
                }
                q.opening = None;
                match opened {
                    Ok(eye) => {
                        q.eye = Some(eye);
                        q.watch_face(cx);
                    }
                    Err(why) => {
                        tracing::warn!(%why, "quick record: the camera");
                        q.say(Notice::warning("The camera couldn't be opened", None), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Follows the camera's pictures for the bubble, while it's open.
    fn watch_face(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |q, _| {
                    let eye = q.eye.as_ref()?;
                    let new = eye.latest().filter(|t| q.face.as_ref().is_none_or(|(ns, _)| *ns != t.ns));
                    Some((new, q.face_pixels()))
                });
                let Ok(Some((taken, side))) = next else { break };
                if let Some(taken) = taken {
                    let ns = taken.ns;
                    let made = cx.background_executor().spawn(async move { inputs::square(&taken, side) }).await;
                    let kept = this.update(cx, |q, cx| {
                        let Some(made) = made.filter(|_| q.eye.is_some()) else { return };
                        let first = q.face.is_none();
                        if let Some((_, old)) = q.face.replace((ns, made)) {
                            // (out of the windows' textures once nothing draws it)
                            cx.defer(move |cx| cx.drop_image(old, None));
                        }
                        q.redraw(&[Piece::Bubble], cx);
                        if first {
                            q.sync(cx);
                        }
                    });
                    if kept.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_millis(12)).await;
            }
        })
        .detach();
    }

    /// Listens to the microphone that's on, and to the others while their list is open.
    fn open_ears(&mut self) {
        let mut wanted: Vec<String> = Vec::new();
        if self.phase == Phase::Bar && self.allowed.mic == Permission::Allowed {
            wanted.extend(self.mic().map(|m| m.id));
            if self.menu == Some(menu::Menu::Mic)
                && let Some(c) = &self.connected
            {
                let others = c.mics.iter().filter(|m| inputs::quiet_to_open(&m.id));
                wanted.extend(others.map(|m| m.id.clone()));
            }
        }
        self.ears.retain(|e| wanted.contains(&e.device));
        for id in wanted {
            if !self.ears.iter().any(|e| e.device == id) {
                #[cfg(feature = "test-hooks")]
                if self.desk.made.is_some() {
                    self.ears.push(check::ear(id));
                    continue;
                }
                self.ears.push(inputs::Ear::open(id));
            }
        }
    }

    /// The bars lit for a microphone, when it's listened to.
    pub fn loudness(&self, mic: &str) -> Option<u8> {
        self.ears.iter().find(|e| e.device == mic).map(inputs::Ear::bars)
    }

    // ------------------------------------------------------------ saying something

    /// Says something for a few seconds.
    pub fn say(&mut self, notice: Notice, cx: &mut Context<Self>) {
        // (nothing has looked at the displays before the bar was first opened)
        if self.desk.screens.is_empty() {
            self.desk.look();
        }
        self.said += 1;
        let id = self.said;
        self.notice = Some(Notice { id, ..notice });
        self.redraw(&[Piece::Notice], cx);
        self.sync(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(7)).await;
            let _ = this.update(cx, |q, cx| {
                if q.notice.as_ref().is_some_and(|n| n.id == id) {
                    q.hush(cx);
                }
            });
        })
        .detach();
    }

    /// Takes what's said away.
    pub fn hush(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.sync(cx);
    }

    // ------------------------------------------------------------ where everything goes

    /// The pieces there are now, and where.
    pub fn wanted(&self) -> Vec<Placed> {
        let mut out: Vec<Placed> = Vec::new();
        let screens = &self.desk.screens;
        let mut put = |piece, frame, unit, keys| out.push(Placed { piece, frame, unit, keys });
        let Some(on) = screens.get(self.on).or(screens.first()) else { return out };
        let shades = self.phase == Phase::Bar && self.prompting.is_none() || matches!(self.phase, Phase::Counting(_));
        if shades {
            for (n, s) in screens.iter().enumerate() {
                put(Piece::Shade(n as u8), s.frame, s.unit, false);
            }
            if let Some((bubble, unit)) = self.bubble_frame().filter(|_| self.ask.is_none() && self.face.is_some()) {
                put(Piece::Bubble, bubble::around(bubble, unit), unit, false);
                let busy = matches!(self.grab, Some(pick::Grab::BubbleSize { .. }));
                if self.bubble_hot && self.phase == Phase::Bar && !busy {
                    put(Piece::Tools, bubble::tools_at(bubble, unit, &screens[self.lit.screen()]), unit, false);
                }
            }
        }
        match self.phase {
            Phase::Bar => {
                let bar = bar::frame(on);
                put(Piece::Bar, bar, on.unit, true);
                if self.mic().is_some()
                    && let Some(at) = self.anchor(Anchor::Level)
                {
                    put(Piece::Level, at, on.unit, false);
                }
                if let Some(ask) = self.ask {
                    put(Piece::Ask, cards::ask_at(ask, bar, on), on.unit, false);
                }
            }
            Phase::Counting(_) => {
                if let Some((lit, n)) = self.lit.target() {
                    let s = screens.get(n).unwrap_or(on);
                    put(Piece::Count, cards::count_at(lit, s), s.unit, true);
                }
            }
            Phase::Recording | Phase::Paused if self.pill_wanted() => {
                let (frame, s) = self.pill_at();
                put(Piece::Pill, frame, s.unit, false);
            }
            _ => {}
        }
        let cards = self.cards_shown();
        let there = screens.get(self.recorded_on).unwrap_or(on);
        if !cards.is_empty() {
            put(Piece::Cards, card::cards_at(&cards, there), there.unit, false);
        }
        if self.notice.is_some() {
            let n = self.notice.as_ref().filter(|n| !n.by_icon).and(screens.get(self.recorded_on)).unwrap_or(on);
            let mut at = cards::notice_at(self.notice.as_ref(), n);
            if !cards.is_empty() && self.notice.as_ref().is_some_and(|n| !n.by_icon) {
                // (over the cards: their window begins above them)
                at.y = card::cards_at(&cards, there).y - at.h + 60.0 * n.unit;
            }
            put(Piece::Notice, at, n.unit, false);
        }
        if let Some(m) = self.menu
            && let Some((frame, unit)) = self.menu_at(m)
        {
            put(Piece::Menu, frame, unit, m == menu::Menu::Pill);
        }
        out
    }

    /// Where a part of the bar is on the desktop.
    fn anchor(&self, a: Anchor) -> Option<Frame> {
        let s = self.desk.screens.get(self.on)?;
        // (a check's bar isn't in a window of its own)
        let bar = if self.desk.made.is_some() { Frame::default() } else { bar::frame(s) };
        let b = *self.anchors.borrow().get(&a)?;
        let at = |v: Pixels| f32::from(v) as f64 * s.unit;
        Some(Frame::new(bar.x + at(b.origin.x), bar.y + at(b.origin.y), at(b.size.width), at(b.size.height)))
    }

    /// What's recorded is one of these.
    pub fn kind(&self) -> Kind {
        self.kept.kind
    }

    /// Record can be pressed.
    pub fn can_record(&self) -> bool {
        self.allowed.screen == Permission::Allowed && self.lit.target().is_some()
    }
}

impl Notice {
    pub fn new(title: impl Into<String>, detail: Option<String>) -> Notice {
        Notice { title: title.into(), detail, show: false, warn: false, by_icon: false, id: 0 }
    }

    pub fn warning(title: impl Into<String>, detail: Option<String>) -> Notice {
        Notice { warn: true, ..Notice::new(title, detail) }
    }
}
