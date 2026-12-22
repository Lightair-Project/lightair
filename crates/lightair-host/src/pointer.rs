//! The drawn pointer (docs/plans/screen-studio.md, "Cursor"): a filter on a screen capture that
//! draws the pointer itself, so it can be bigger, smoother and styled. The capture's own cursor
//! is turned off while it's on (`reconcile::source_settings`).
//!
//! - The pointer comes from `lightair_platform::source` each frame and is followed by a critically
//!   damped spring (smoothing), tilted by its speed, and faded out when it rests.
//! - Shapes are Lightair's own, drawn here at a high resolution (an arrow, an I-beam, a
//!   crosshair; a dot and a ring as styles), so they stay sharp at any size. Any other pointer
//!   (a hand, a resize arrow, an app's own) is the system's own picture (macOS,
//!   `lightair_platform::system_pointer`).
//! - Clicks (when the OS lets Lightair see them) draw a circle or a ripple.
//!
//! - The follow-zoom (docs/plans/screen-studio.md, "Auto zoom", live): in to where a click was
//!   and out again after a while without one, or always in, following the pointer. Scale and
//!   centre move on critically damped springs; the view keeps the pointer inside it and never
//!   leaves the capture. The pointer and clicks are drawn zoomed too.
//!
//! A screen object's [`lightair_model::ScreenZoomPointer`] draws one of these on it, its own: the
//! same capture may look different in the next scene ([`style_of`]). The effect catalog's "Drawn
//! pointer" is the same without the zoom, on every object showing its source.
//!
//! Positions map from display points to the capture's pixels through the frame of what it
//! captures: its display, or its window where the window is now (read a few times a second);
//! the main display when that can't be told (`capture_frame`).
//!
//! The state lives here (`Pointer`, `Style`, the clicks, the badge); the compositor
//! (lightair-preview) draws from it.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lightair_platform::input::{self, Event, Recorder, Shape};
use lightair_platform::system_pointer;

pub const KIND: &str = lightair_model::catalog::POINTER_KIND;

use lightair_render::shapes::{arrow, crosshair, ibeam};
/// The pointer's size in display points at size 1.
const POINTS: f32 = 22.0;
/// The side of the system pointer's picture in display points, at its own size.
const SYSTEM_POINTS: f32 = 32.0;
/// How long a click's effect lasts.
const CLICK: Duration = Duration::from_millis(450);

// ------------------------------------------------------------------ clicks

/// Clicks seen lately, for every pointer filter (one listener for all of them).
struct Clicks {
    recorder: Option<Recorder>,
    started: Instant,
    recent: VecDeque<(Instant, f32, f32)>,
    /// The last click (where typing most likely goes when the field's caret can't be told), and
    /// when a typing follow-zoom last asked (keys are looked into only while one does).
    last_click: Option<(f32, f32)>,
    typing_wanted: Option<Instant>,
    /// Keys for the keycaps: kept only while a look asks (and for what it asks), as `at` ms
    /// since `started`; `keys_open` are the codes held that were kept.
    keys: VecDeque<lightair_render::keycaps::KeyEv>,
    keys_wanted: Option<(Instant, lightair_model::KeyWhich)>,
    keys_open: std::collections::HashSet<u16>,
    users: usize,
}

static CLICKS: Mutex<Option<Clicks>> = Mutex::new(None);

fn clicks_join() {
    let mut c = CLICKS.lock().unwrap();
    let c = c.get_or_insert_with(|| Clicks {
        recorder: None,
        started: Instant::now(),
        recent: VecDeque::new(),
        last_click: None,
        typing_wanted: None,
        keys: VecDeque::new(),
        keys_wanted: None,
        keys_open: Default::default(),
        users: 0,
    });
    c.users += 1;
    if c.recorder.is_none() && input::can_listen() {
        c.started = Instant::now();
        c.recorder = Some(Recorder::start(30));
    }
}

fn clicks_leave() {
    let mut guard = CLICKS.lock().unwrap();
    if let Some(c) = guard.as_mut() {
        c.users = c.users.saturating_sub(1);
        if c.users == 0 {
            *guard = None;
        }
    }
}

/// Clicks in the last `CLICK`, oldest first.
fn recent_clicks() -> Vec<(Instant, f32, f32)> {
    let mut guard = CLICKS.lock().unwrap();
    let Some(c) = guard.as_mut() else { return Vec::new() };
    if let Some(r) = &c.recorder {
        // typed in a password field (secure input): never shown, never kept
        let secure = input::secure_input();
        for s in r.take() {
            if let Some((_, which)) = c.keys_wanted.filter(|(t, _)| t.elapsed() < Duration::from_secs(2))
                && !secure
            {
                use lightair_render::keycaps::{KeyEv, is_shown};
                let at_ms = s.at.as_millis() as u64;
                match s.event {
                    Event::KeyDown { code, modifiers } if is_shown(code, modifiers, which) => {
                        c.keys_open.insert(code);
                        c.keys.push_back(KeyEv { at_ms, down: true, code, modifiers });
                    }
                    Event::KeyUp { code, modifiers } if c.keys_open.remove(&code) => {
                        c.keys.push_back(KeyEv { at_ms, down: false, code, modifiers });
                    }
                    _ => {}
                }
            }
            match s.event {
                Event::Down { x, y, .. } => {
                    c.recent.push_back((c.started + s.at, x, y));
                    c.last_click = Some((x, y));
                }
                // a key that isn't a shortcut (⌘ or Ctrl held): whether it went into a text field
                // is told in the background (`text_focus`)
                Event::KeyDown { modifiers, .. }
                    if modifiers & (input::modifiers::COMMAND | input::modifiers::CONTROL) == 0
                        && c.typing_wanted.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) =>
                {
                    crate::text_focus::key_typed(c.started + s.at);
                }
                _ => {}
            }
        }
    }
    let now = Instant::now();
    while c.recent.front().is_some_and(|(t, ..)| now.duration_since(*t) > CLICK) {
        c.recent.pop_front();
    }
    c.recent.iter().copied().collect()
}

/// The keys pressed lately that the keycaps show with `which` (what `is_shown` lets through,
/// kept for 15 s), and now in ms on their clock; asking switches the keys' listening on for a
/// moment. Nothing is kept when nobody asks, or in secure input.
fn live_keys(which: lightair_model::KeyWhich) -> (Vec<lightair_render::keycaps::KeyEv>, u64) {
    {
        let mut guard = CLICKS.lock().unwrap();
        let Some(c) = guard.as_mut() else { return (Vec::new(), 0) };
        let first = c.keys_wanted.is_none_or(|(t, w)| w != which || t.elapsed() > Duration::from_secs(2));
        c.keys_wanted = Some((Instant::now(), which));
        if first {
            c.keys.clear();
            c.keys_open.clear();
        }
    }
    recent_clicks();
    let mut guard = CLICKS.lock().unwrap();
    let Some(c) = guard.as_mut() else { return (Vec::new(), 0) };
    let now = c.started.elapsed().as_millis() as u64;
    while c.keys.front().is_some_and(|k| now.saturating_sub(k.at_ms) > 15_000) {
        c.keys.pop_front();
    }
    (c.keys.iter().copied().collect(), now)
}

/// When a key was last typed into a text field, and where to look: its caret, else the last
/// click (display points).
fn typing() -> (Option<Instant>, Option<(f32, f32)>) {
    recent_clicks();
    let last_click = {
        let mut guard = CLICKS.lock().unwrap();
        let Some(c) = guard.as_mut() else { return (None, None) };
        c.typing_wanted = Some(Instant::now());
        c.last_click
    };
    match crate::text_focus::last_in_field() {
        Some((at, caret)) => (Some(at), caret.or(last_click)),
        None => (None, None),
    }
}

// ------------------------------------------------------------------ following, on a key

/// Zoomed in, following the pointer, on looks whose zoom is "toggle" (a shortcut turns it on
/// and off again).
static FOLLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// When following was turned on or off, and what it became (the newest last; the last 256), so a
/// Studio take can zoom where the live picture did.
static FOLLOW_CHANGES: Mutex<VecDeque<(Instant, bool)>> = Mutex::new(VecDeque::new());

/// Turns following on or off: whether it's on now.
pub fn toggle_follow() -> bool {
    let on = !FOLLOW.fetch_xor(true, std::sync::atomic::Ordering::Relaxed);
    let mut changes = FOLLOW_CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    changes.push_back((Instant::now(), on));
    if changes.len() > 256 {
        changes.pop_front();
    }
    on
}

/// Where following was on from `from` until now: (from, to), the one still on ending now.
pub fn followed_since(from: Instant) -> Vec<(Instant, Instant)> {
    let changes: Vec<(Instant, bool)> =
        FOLLOW_CHANGES.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().filter(|c| c.0 > from).collect();
    // on at `from`: the opposite of what the first change after it made it, else as it is now
    let mut on_since = match changes.first() {
        Some(c) => (!c.1).then_some(from),
        None => following().then_some(from),
    };
    let mut spans = Vec::new();
    for (at, on) in changes {
        match (on, on_since) {
            (true, None) => on_since = Some(at),
            (false, Some(a)) => {
                spans.push((a, at));
                on_since = None;
            }
            _ => {}
        }
    }
    if let Some(a) = on_since {
        spans.push((a, Instant::now()));
    }
    spans
}

pub fn following() -> bool {
    FOLLOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// How a drawn pointer and its follow-zoom look and behave: a drawn pointer effect's settings, or a
/// screen object's [`lightair_model::ScreenZoomPointer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    style: i64,
    size: f32,
    smoothing: f32,
    tilt: bool,
    idle: f32,
    clicks: i64,
    arrow_only: bool,
    /// 0xAABBGGRR
    color: u32,
    /// Draws the pointer (off: only zooms, the capture keeps its own).
    draw: bool,
    /// 0 off, 1 on clicks, 2 always, 3 on a shortcut (`ScreenZoomPointer`'s).
    zoom: i64,
    zoom_scale: f32,
    zoom_hold: f32,
    zoom_motion: f32,
    /// On clicks: typing zooms in too, looking where the last click was.
    zoom_typing: bool,
    /// Tells the badge by the real pointer when it's live and zoomed in.
    zoom_badge: bool,
    /// The keys pressed, drawn over the capture.
    keys: lightair_model::Keycaps,
    /// The pointer as the system draws it: its picture, its size, where it is ([`Style::plain`]).
    plain: bool,
}

impl Style {
    /// The pointer as the system draws it, for a screen shown as captured whose capture leaves
    /// the pointer out (another object showing it draws its own).
    pub fn plain() -> Style {
        Style::from_json(&serde_json::Value::Null).plainly()
    }

    /// [`Style::plain`]'s pointer with this one's zoom and keys.
    pub fn plainly(self) -> Style {
        let own = Style { style: 0, size: 1.0, smoothing: 0.0, tilt: false, idle: 0.0, clicks: 0, ..self };
        Style { arrow_only: false, draw: true, plain: true, ..own }
    }

    /// Of a screen object's look.
    pub fn of_look(look: &lightair_model::ScreenZoomPointer) -> Style {
        Style::from_json(&look_settings(look))
    }

    /// From the settings as JSON (an effect's, or a look's), with the defaults for what's
    /// missing.
    pub fn from_json(s: &serde_json::Value) -> Style {
        let float = |k: &str, d: f64| s.get(k).and_then(serde_json::Value::as_f64).unwrap_or(d) as f32;
        let int = |k: &str, d: i64| s.get(k).and_then(serde_json::Value::as_i64).unwrap_or(d);
        let flag = |k: &str, d: bool| s.get(k).and_then(serde_json::Value::as_bool).unwrap_or(d);
        Style {
            style: int("style", 0),
            size: float("size", 1.5).clamp(0.25, 6.0),
            smoothing: float("smoothing", 0.5).clamp(0.0, 1.0),
            tilt: flag("tilt", true),
            idle: float("idle_s", 3.0).max(0.0),
            clicks: int("clicks", 2),
            arrow_only: flag("arrow_only", false),
            // "#RRGGBB" (an older workspace's 0xAABBGGRR number too), kept in OBS's order to draw
            color: lightair_model::Colour::get(s, "color", lightair_model::Colour::from_obs(0xFFFF_9000)).obs(),
            draw: flag("draw", true),
            zoom: int("zoom", 0),
            zoom_scale: float("zoom_scale", 2.0).clamp(1.0, 6.0),
            zoom_hold: float("zoom_hold_s", 2.0).max(0.2),
            zoom_motion: float("zoom_motion", 0.5).clamp(0.0, 1.0),
            zoom_typing: flag("zoom_typing", true),
            zoom_badge: flag("zoom_badge", true),
            keys: s.get("keys").and_then(|k| serde_json::from_value(k.clone()).ok()).unwrap_or_default(),
            plain: false,
        }
    }

    /// The colour of the dot, ring and click disc (0xAABBGGRR).
    pub fn color(&self) -> u32 {
        self.color
    }

    /// Whether the zoom badge by the real pointer counts this pointer.
    pub fn badge(&self) -> bool {
        self.zoom_badge
    }
}

/// The follow-zoom's camera (capture pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cam {
    scale: f32,
    scale_v: f32,
    center: (f32, f32),
    center_v: (f32, f32),
    /// Where it's heading (the pointer kept inside the view).
    aim: (f32, f32),
}

impl Cam {
    fn new(size: (f32, f32)) -> Cam {
        let c = (size.0 / 2.0, size.1 / 2.0);
        Cam { scale: 1.0, scale_v: 0.0, center: c, center_v: (0.0, 0.0), aim: c }
    }
}

/// Where the view heads: as it was while the pointer stays within its middle, else moved just
/// enough to bring it back in; kept inside the capture.
fn aim_at(aim: (f32, f32), pointer: (f32, f32), scale: f32, size: (f32, f32)) -> (f32, f32) {
    let scale = scale.max(1.0);
    let half = (size.0 / scale / 2.0, size.1 / scale / 2.0);
    // the middle 60% of the view
    let slack = (half.0 * 0.6, half.1 * 0.6);
    let follow = |a: f32, p: f32, s: f32| {
        if p > a + s {
            p - s
        } else if p < a - s {
            p + s
        } else {
            a
        }
    };
    let a = (follow(aim.0, pointer.0, slack.0), follow(aim.1, pointer.1, slack.1));
    (a.0.clamp(half.0, (size.0 - half.0).max(half.0)), a.1.clamp(half.1, (size.1 - half.1).max(half.1)))
}

/// The part of the capture shown (x, y, w, h in its pixels) by a camera at `center`, `scale`.
fn view_rect(center: (f32, f32), scale: f32, size: (f32, f32)) -> (f32, f32, f32, f32) {
    let scale = scale.max(1.0);
    let (w, h) = (size.0 / scale, size.1 / scale);
    let x = (center.0 - w / 2.0).clamp(0.0, size.0 - w);
    let y = (center.1 - h / 2.0).clamp(0.0, size.1 - h);
    (x, y, w, h)
}

/// One step of the camera towards `scale` and the pointer (capture pixels).
fn cam_step(
    cam: &mut Cam,
    want_scale: f32,
    pointer: (f32, f32),
    size: (f32, f32),
    motion: f32,
    dt: f32,
    snap_aim: bool,
) {
    cam.aim = if snap_aim {
        aim_at(pointer, pointer, want_scale, size)
    } else {
        aim_at(cam.aim, pointer, want_scale.max(cam.scale), size)
    };
    // when out, it heads back to the middle
    let aim = if want_scale <= 1.001 { (size.0 / 2.0, size.1 / 2.0) } else { cam.aim };
    let omega = 14.0 - 10.0 * motion.clamp(0.0, 1.0);
    (cam.scale, cam.scale_v) = spring(cam.scale, cam.scale_v, want_scale, omega, dt);
    let (x, vx) = spring(cam.center.0, cam.center_v.0, aim.0, omega, dt);
    let (y, vy) = spring(cam.center.1, cam.center_v.1, aim.1, omega, dt);
    cam.center = (x, y);
    cam.center_v = (vx, vy);
}

/// What a pointer draws: the part of the capture shown (x, y, w, h as fractions of it; `None`:
/// all of it, not zoomed), then the sprites over it, in order, in the capture's pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawing {
    pub view: Option<(f32, f32, f32, f32)>,
    pub sprites: Vec<Sprite>,
    /// The keys pressed (`lightair_render::keycaps`), in the capture's pixels, not zoomed.
    pub keys: Vec<lightair_render::keycaps::Shown>,
}

impl Drawing {
    /// Where the pointer is drawn (the capture's pixels), when it shows on it.
    pub fn pointer(&self) -> Option<(f32, f32)> {
        self.sprites.last().filter(|s| s.opacity > 0.001).map(|s| s.at)
    }
}

/// A picture drawn square, `size` pixels on a side, with its hot spot (a fraction of the size)
/// at `at`, turned by `angle` degrees about it, at `opacity`. Art is premultiplied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sprite {
    pub art: Art,
    pub at: (f32, f32),
    pub size: f32,
    pub hot: (f32, f32),
    pub angle: f32,
    pub opacity: f32,
}

/// Which picture a sprite draws: Lightair's own shapes (`lightair_render::shapes`, the dot, ring
/// and click disc in the style's colour), or the system pointer's own ([`Pointer::picture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Art {
    Arrow,
    IBeam,
    Crosshair,
    Dot,
    Ring,
    ClickRing,
    ClickDisc,
    System,
}

/// The hot spots of the arrow, the I-beam and the crosshair.
fn hots() -> [(f32, f32); 3] {
    static HOTS: std::sync::OnceLock<[(f32, f32); 3]> = std::sync::OnceLock::new();
    *HOTS.get_or_init(|| [arrow().hot, ibeam().hot, crosshair().hot])
}

/// A drawn pointer's state, stepped each frame ([`Pointer::tick`]): where it is (followed on a
/// spring), how it's turned and faded, its shape, and the follow-zoom's camera. Lightair's
/// compositor draws from it ([`Pointer::drawing`]).
pub struct Pointer {
    look: Style,
    /// Followed position (display points), its velocity, the tilt.
    pos: Option<(f32, f32)>,
    vel: (f32, f32),
    tilt: f32,
    /// When the pointer last moved, and the opacity now.
    moved: Instant,
    last_target: (f32, f32),
    opacity: f32,
    shape: Shape,
    /// The follow-zoom: its camera, until when it stays in, the newest click seen.
    cam: Option<Cam>,
    zoom_until: Option<Instant>,
    last_click: Option<Instant>,
    /// The newest key seen (typing zooms in too).
    last_typed: Option<Instant>,
    /// What the capture shows, in global display points (its display, or its window where it
    /// is now), and when that was last read.
    frame: Option<(f32, f32, f32, f32)>,
    frame_read: Option<Instant>,
    /// The system pointer's own picture, when it's a shape Lightair has no art for (a hand, a
    /// resize arrow, an app's own pointer).
    picture: Option<system_pointer::Picture>,
}

impl Pointer {
    /// A pointer drawn as `look` says (clicks are listened for while any pointer exists).
    pub fn new(look: Style) -> Pointer {
        clicks_join();
        Pointer {
            look,
            pos: None,
            vel: (0.0, 0.0),
            tilt: 0.0,
            moved: Instant::now(),
            last_target: (f32::NAN, f32::NAN),
            opacity: 1.0,
            shape: Shape::Arrow,
            cam: None,
            zoom_until: None,
            last_click: None,
            last_typed: None,
            frame: None,
            frame_read: None,
            picture: None,
        }
    }

    /// Another pointer from where this one is now (its place, its zoom), drawn as `look` says: a
    /// screen that comes on air while it's shown elsewhere carries on from there.
    pub fn fork(&self, look: Style) -> Pointer {
        clicks_join();
        Pointer { look, picture: self.picture.clone(), ..*self }
    }

    pub fn look(&self) -> &Style {
        &self.look
    }

    pub fn set_look(&mut self, look: Style) {
        self.look = look;
    }

    /// The follow-zoom's scale now (`None`: not zooming).
    pub fn zoom(&self) -> Option<f32> {
        self.cam.map(|c| c.scale)
    }

    /// How far in it is, 0 (out) to 1 (as far as its look goes).
    pub fn zoom_progress(&self) -> f32 {
        self.cam.map_or(0.0, |c| lightair_render::shrink::progress(c.scale, self.look.zoom_scale))
    }

    /// The system pointer's own picture, which [`Art::System`] draws.
    pub fn picture(&self) -> Option<&system_pointer::Picture> {
        self.picture.as_ref()
    }

    /// One step of `dt` seconds, for a capture `size` pixels big. `frame` says where the capture
    /// is (its display, or its window, in display points; `None`: the main display): asked a few
    /// times a second.
    pub fn tick(&mut self, dt: f32, size: (u32, u32), frame: impl FnOnce() -> Option<(f32, f32, f32, f32)>) {
        let dt = dt.clamp(1e-4, 0.1);
        let target = input::pointer();
        if target != self.last_target {
            self.last_target = target;
            self.moved = Instant::now();
        }
        // smoothing 0: stiff (follows at once); 1: a slow glide
        let omega = 60.0 - 52.0 * self.look.smoothing;
        let (x, y) = self.pos.unwrap_or(target);
        let (nx, vx) = spring(x, self.vel.0, target.0, omega, dt);
        let (ny, vy) = spring(y, self.vel.1, target.1, omega, dt);
        self.pos = Some(if self.look.plain { target } else { (nx, ny) });
        self.vel = (vx, vy);
        let want_tilt = if self.look.tilt { (vx * 0.012).clamp(-14.0, 14.0) } else { 0.0 };
        self.tilt += (want_tilt - self.tilt) * (dt * 12.0).min(1.0);
        let idle = self.look.idle > 0.0 && self.moved.elapsed().as_secs_f32() > self.look.idle;
        let want = if idle { 0.0 } else { 1.0 };
        self.opacity += (want - self.opacity) * (dt * 8.0).min(1.0);
        self.shape = if self.look.arrow_only { Shape::Arrow } else { input::shape() };
        self.picture = if self.look.arrow_only {
            None
        } else {
            system_pointer::now()
                .filter(|p| self.look.plain || !matches!(p.shape, Some(Shape::Arrow | Shape::IBeam | Shape::Crosshair)))
        };
        // where the capture is (a window moves): read a few times a second
        if self.frame_read.is_none_or(|t| t.elapsed() > Duration::from_millis(250)) {
            self.frame = frame();
            self.frame_read = Some(Instant::now());
        }
        self.zoom_tick(size, dt);
    }

    /// What to draw over a capture `size` pixels big, now.
    pub fn drawing(&self, size: (u32, u32)) -> Drawing {
        let (tw, th) = size;
        if tw == 0 || th == 0 {
            return Drawing::default();
        }
        let size_px = (tw as f32, th as f32);
        let view_px = self.cam.filter(|c| c.scale > 1.001).map(|c| view_rect(c.center, c.scale, size_px));
        let view = view_px.map(|(x, y, w, h)| (x / size_px.0, y / size_px.1, w / size_px.0, h / size_px.1));
        let mut sprites = Vec::new();
        let keys = self.keys(size);
        let Some((px, py)) = self.pos.filter(|_| self.look.draw) else { return Drawing { view, sprites, keys } };
        // display points → the capture's pixels → the view's
        let (dx, dy, dw, _) = self.frame.unwrap_or_else(input::main_display);
        let scale = if dw > 0.0 { tw as f32 / dw } else { 1.0 };
        let (vx, vy, vk) = match view_px {
            Some((vx, vy, vw, _)) => (vx, vy, size_px.0 / vw),
            None => (0.0, 0.0, 1.0),
        };
        let place = |x: f32, y: f32| (((x - dx) * scale - vx) * vk, ((y - dy) * scale - vy) * vk);
        let points = if self.look.plain && self.picture.is_some() { SYSTEM_POINTS } else { POINTS };
        let size = points * self.look.size * scale * vk;
        // clicks under the pointer
        if self.look.clicks > 0 {
            let now = Instant::now();
            for (at, cx, cy) in recent_clicks() {
                let k = (now.duration_since(at).as_secs_f32() / CLICK.as_secs_f32()).clamp(0.0, 1.0);
                let (art, grow, fade) = if self.look.clicks == 1 {
                    (Art::ClickDisc, 0.9 + 0.3 * k, 0.45)
                } else {
                    (Art::ClickRing, 0.6 + 1.4 * k, 0.9)
                };
                sprites.push(Sprite {
                    art,
                    at: place(cx, cy),
                    size: size * 1.6 * grow,
                    hot: (0.5, 0.5),
                    angle: 0.0,
                    opacity: fade * (1.0 - k) * self.opacity,
                });
            }
        }
        let [arrow_hot, ibeam_hot, cross_hot] = hots();
        let (art, hot, angle) = match (self.look.style, self.shape) {
            (1, _) => (Art::Dot, (0.5, 0.5), 0.0),
            (2, _) => (Art::Ring, (0.5, 0.5), 0.0),
            (_, _) if let Some(p) = &self.picture => (Art::System, p.hot, 0.0),
            (_, Shape::IBeam) => (Art::IBeam, ibeam_hot, 0.0),
            (_, Shape::Crosshair) => (Art::Crosshair, cross_hot, 0.0),
            _ => (Art::Arrow, arrow_hot, self.tilt),
        };
        sprites.push(Sprite { art, at: place(px, py), size, hot, angle, opacity: self.opacity });
        Drawing { view, sprites, keys }
    }

    /// The keycaps showing now over a capture `size` pixels big.
    fn keys(&self, size: (u32, u32)) -> Vec<lightair_render::keycaps::Shown> {
        let k = self.look.keys;
        if !k.on || !input::can_listen() {
            return Vec::new();
        }
        let (events, now) = live_keys(k.which);
        if events.is_empty() {
            return Vec::new();
        }
        lightair_render::keycaps::Track::build(&events, &k, &[]).shown(now, size)
    }

    /// The follow-zoom, a step on.
    fn zoom_tick(&mut self, size: (u32, u32), dt: f32) {
        // toggle: in, following, while the shortcut has it on; else out
        let mode = match self.look.zoom {
            3 if following() => 2,
            3 => 1,
            m => m,
        };
        if mode == 0 || size.0 == 0 || size.1 == 0 {
            self.cam = None;
            self.zoom_until = None;
            return;
        }
        let size = (size.0 as f32, size.1 as f32);
        let (dx, dy, dw, dh) = self.frame.unwrap_or_else(input::main_display);
        let k = if dw > 0.0 { size.0 / dw } else { 1.0 };
        let Some((px, py)) = self.pos else { return };
        let pointer = ((px - dx) * k, (py - dy) * k);
        // whether a point of the desktop is on this screen: what happens on another isn't its
        let here = |(x, y): (f32, f32)| x >= dx && y >= dy && x < dx + dw && y < dy + dh;
        // a new click on it: in (again) for a while, looking at it
        let newest = recent_clicks().iter().rfind(|c| here((c.1, c.2))).map(|c| c.0);
        let clicked = newest.is_some_and(|n| self.last_click.is_none_or(|l| n > l));
        if clicked {
            self.last_click = newest;
        }
        let now = Instant::now();
        let was_in = self.zoom_until.is_some_and(|u| u > now);
        if clicked {
            self.zoom_until = Some(now + Duration::from_secs_f32(self.look.zoom_hold));
        }
        // typing into a text field (on clicks): in as well, looking at its caret (or where the last
        // click went), and staying there while the keys keep coming
        let (typed, click_at) = if mode == 1 && self.look.zoom_typing { typing() } else { (None, None) };
        let typed = typed.filter(|_| here(click_at.unwrap_or((px, py))));
        let new_key = typed.is_some_and(|t| self.last_typed.is_none_or(|l| t > l));
        if new_key {
            self.last_typed = typed;
            self.zoom_until = Some(now + Duration::from_secs_f32(self.look.zoom_hold));
        }
        let typing_now = typed.is_some_and(|t| now.duration_since(t) < Duration::from_secs_f32(self.look.zoom_hold));
        let focus = match click_at.filter(|_| typing_now && !clicked) {
            Some((cx_, cy_)) => ((cx_ - dx) * k, (cy_ - dy) * k),
            None => pointer,
        };
        let zoomed = match (mode, self.look.zoom) {
            (2, _) => true,
            // toggled out: clicks don't zoom
            (_, 3) => false,
            _ => self.zoom_until.is_some_and(|u| u > now),
        };
        let want = if zoomed { self.look.zoom_scale } else { 1.0 };
        // "zoom to here" (PiAir, crate::zoom_to): in to that point while it lasts
        let asked = crate::zoom_to::current().filter(|r| here(r.at));
        let (want, focus) = match asked {
            Some(r) => (r.scale.unwrap_or(self.look.zoom_scale.max(1.5)), ((r.at.0 - dx) * k, (r.at.1 - dy) * k)),
            None => (want, focus),
        };
        let snap = asked.is_some_and(|r| now.duration_since(r.since) < Duration::from_millis(50));
        let cam = self.cam.get_or_insert_with(|| Cam::new(size));
        cam_step(
            cam,
            want,
            focus,
            size,
            self.look.zoom_motion,
            dt,
            snap || ((clicked || new_key) && !was_in && mode == 1),
        );
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        clicks_leave();
    }
}

// ------------------------------------------------------------------ the badge

/// Each zoomed-in filter on a live capture (with its badge on): its zoom, and when it said so
/// (by filter).
static LIVE_ZOOMS: std::sync::Mutex<Vec<(usize, f32, Instant)>> = std::sync::Mutex::new(Vec::new());

/// Says how far a pointer on a live capture is zoomed in now (`None`: not, or gone), by a key of
/// its own (a filter's address, a compositor's source).
pub fn report_zoom(filter: usize, zoom: Option<f32>) {
    let mut all = LIVE_ZOOMS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|z| z.0 != filter);
    if let Some(scale) = zoom {
        all.push((filter, scale, Instant::now()));
    }
}

/// What viewers see now, for the badge by the real pointer (`lightair_platform::pointer_badge`):
/// the most a live capture is zoomed in; `None` when none is.
pub fn live_zoom() -> Option<f32> {
    let all = LIVE_ZOOMS.lock().unwrap_or_else(|e| e.into_inner());
    all.iter().filter(|z| z.2.elapsed() < Duration::from_millis(500) && z.1 > 1.02).map(|z| z.1).reduce(f32::max)
}

/// One step of a critically damped spring towards `target` (implicit, stable at any `dt`).
fn spring(x: f32, v: f32, target: f32, omega: f32, dt: f32) -> (f32, f32) {
    let f = 1.0 + 2.0 * dt * omega;
    let oo = omega * omega;
    let (hoo, hhoo) = (dt * oo, dt * dt * oo);
    let inv = 1.0 / (f + hhoo);
    ((f * x + dt * v + hhoo * target) * inv, (v + hoo * (target - x)) * inv)
}

/// A screen's `ScreenZoomPointer` as the drawn pointer effect's settings.
fn look_settings(l: &lightair_model::ScreenZoomPointer) -> serde_json::Value {
    serde_json::json!({
        "draw": l.pointer_drawn && !l.pointer_hidden,
        // the capture's own pointer goes when Lightair draws one, or when there's to be none
        "hide_capture": l.pointer_drawn || l.pointer_hidden,
        "style": l.pointer_style,
        "size": l.pointer_size,
        "smoothing": l.pointer_smoothing,
        "tilt": l.pointer_tilt,
        "idle_s": l.pointer_idle_s,
        // clicks are drawn with the pointer
        "clicks": if l.pointer_drawn && !l.pointer_hidden { l.clicks } else { 0 },
        "arrow_only": false,
        "color": l.pointer_color,
        "zoom": l.zoom,
        "zoom_scale": l.zoom_scale,
        "zoom_hold_s": l.zoom_hold_s,
        "zoom_motion": l.zoom_motion,
        "zoom_typing": l.zoom_typing,
        "zoom_badge": l.zoom_badge,
        "keys": l.keys,
    })
}

/// The side of the system pointer's picture ([`Pointer::picture`]), in pixels.
pub fn system_side() -> u32 {
    system_pointer::SIDE as u32
}

/// The pointer drawn on `object`, showing `source`, when there's one: its own look (a screen
/// capture's), else its source's drawn pointer effect.
pub fn style_of(object: &lightair_model::Object, source: &lightair_model::Source) -> Option<Style> {
    if let Some(look) = object.screen.as_ref().filter(|_| is_screen(source)) {
        return Some(Style::of_look(look));
    }
    pointer_effect(source).map(|e| Style::from_json(&e.settings))
}

/// `source`'s drawn pointer effect, when it's on.
fn pointer_effect(source: &lightair_model::Source) -> Option<&lightair_model::Effect> {
    source.effects.iter().find(|e| e.enabled && (e.kind == KIND || e.kind == lightair_model::catalog::OLD_POINTER_KIND))
}

/// Whether `object`, showing `source`, has its pointer drawn (or hidden) by Lightair, so the
/// capture leaves the system's out.
pub fn own_pointer(object: &lightair_model::Object, source: &lightair_model::Source) -> bool {
    match object.screen.as_ref().filter(|_| is_screen(source)) {
        Some(look) => look.own_pointer(),
        None => pointer_effect(source).is_some(),
    }
}

/// How screen capture `source` looks where it's shown: its object's look in the scene on air,
/// else in the show's overlays, else in the first scene that has one for it. For what shows or
/// records a source by itself, apart from any scene.
pub fn look_for(
    ws: &lightair_model::Workspace,
    source: lightair_model::Id,
) -> Option<&lightair_model::ScreenZoomPointer> {
    let on_air = ws.program.iter().chain(&ws.show.overlays).filter_map(|p| ws.scene(*p));
    on_air
        .chain(ws.scenes.iter())
        .flat_map(|scene| &scene.objects)
        .find_map(|o| o.screen.as_ref().filter(|_| o.source == Some(source)))
}

/// What a document screen source captures, in global display points: its window where it is
/// now, or its display. `None`: the main display.
pub fn frame_of(source: &lightair_model::Source) -> Option<(f32, f32, f32, f32)> {
    use lightair_model::kinds;
    let s = &source.settings;
    let text = |k: &str| match &s[k] {
        serde_json::Value::String(t) => t.trim().to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    match s["mode"].as_i64().unwrap_or(kinds::DISPLAY) {
        kinds::WINDOW | kinds::GAME => input::window_frame(&text("window")),
        _ => input::display_frame(&text("display")),
    }
}

/// Whether `source` is a screen capture (the document's kind, or the platform kinds an older or
/// imported document names).
pub fn is_screen(source: &lightair_model::Source) -> bool {
    lightair_model::kinds::is_screen(&source.kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spring_settles_without_overshoot() {
        let (mut x, mut v) = (0.0f32, 0.0f32);
        let mut max = 0.0f32;
        for _ in 0..240 {
            (x, v) = spring(x, v, 100.0, 20.0, 1.0 / 60.0);
            max = max.max(x);
        }
        assert!((x - 100.0).abs() < 0.5, "{x}");
        assert!(max <= 100.01, "critically damped: no overshoot ({max})");
    }

    #[test]
    fn the_zoom_keeps_the_pointer_in_view_and_the_view_on_the_capture() {
        let size = (1920.0, 1080.0);
        // in the middle, a small move doesn't move it; a big one brings the pointer back in
        let aim = (960.0, 540.0);
        assert_eq!(aim_at(aim, (1000.0, 560.0), 2.0, size), aim);
        let moved = aim_at(aim, (1500.0, 540.0), 2.0, size);
        let (x, _, w, _) = view_rect(moved, 2.0, size);
        assert!(1500.0 > x && 1500.0 < x + w, "the pointer is in the view: {moved:?}");
        // at the corner it stops at the edge
        let (x, y, w, h) = view_rect(aim_at(aim, (0.0, 0.0), 2.0, size), 2.0, size);
        assert_eq!((x, y, w, h), (0.0, 0.0, 960.0, 540.0));
        let (x, y, ..) = view_rect((1900.0, 1070.0), 3.0, size);
        assert_eq!((x, y), (1920.0 - 640.0, 1080.0 - 360.0));
    }

    #[test]
    fn the_zoom_goes_in_and_comes_back_out() {
        let size = (1920.0, 1080.0);
        let mut cam = Cam::new(size);
        let step = 1.0 / 60.0;
        cam_step(&mut cam, 2.0, (1600.0, 300.0), size, 0.5, step, true);
        for _ in 0..120 {
            cam_step(&mut cam, 2.0, (1600.0, 300.0), size, 0.5, step, false);
        }
        assert!((cam.scale - 2.0).abs() < 0.02, "in: {cam:?}");
        let (x, y, w, h) = view_rect(cam.center, cam.scale, size);
        assert!(1600.0 > x && 1600.0 < x + w && 300.0 > y && 300.0 < y + h, "looking at it: {cam:?}");
        for _ in 0..180 {
            cam_step(&mut cam, 1.0, (1600.0, 300.0), size, 0.5, step, false);
        }
        assert!((cam.scale - 1.0).abs() < 0.02, "out again: {cam:?}");
    }
}
