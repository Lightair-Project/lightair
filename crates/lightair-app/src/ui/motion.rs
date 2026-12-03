//! Motion (docs/06-design-system.md, "Motion"): the standard durations and curves, and values
//! that ease toward where they're going and ask for frames only while they move.
//!
//! GPUI draws a whole view again on every frame it's asked for, so nothing here asks for frames
//! at rest: a view asks for the next frame only while one of its values is moving
//! ([`Eased::moving`]), and stops when they've all arrived.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::*;

/// Hover, press, toggles, a list's row coming in or going, a page's content fading in.
pub const FAST: Duration = Duration::from_millis(120);
/// Expanding and collapsing, a panel's height following its content, popovers, menus.
pub const BASE: Duration = Duration::from_millis(180);
/// Sheets, docking, reordering, anything that travels across a panel.
pub const SLOW: Duration = Duration::from_millis(260);

/// How a value travels from where it was to where it's going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    /// Starts quickly and settles: things coming in, answering a click.
    Out,
    /// Starts and settles gently: things changing size in place (expand, collapse, reflow).
    InOut,
}

impl Curve {
    /// Where the value is at `t` (0 at the start, 1 at the end) of its run.
    pub fn at(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Curve::Out => 1.0 - (1.0 - t).powi(3),
            Curve::InOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

static REDUCE: AtomicBool = AtomicBool::new(false);

/// Development: `LIGHTAIR_MOTION_SCALE=10` plays every animation ten times slower, so a check
/// can capture it on its way.
pub fn slowed() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| {
        std::env::var("LIGHTAIR_MOTION_SCALE")
            .ok()
            .and_then(|v| v.parse().ok())
            .filter(|s: &f32| *s > 0.0)
            .unwrap_or(1.0)
    })
}

/// `d` as it plays ([`slowed`] in a check).
fn played(d: Duration) -> Duration {
    d.mul_f32(slowed())
}

/// The system asks for less motion: values go straight to where they're going.
pub fn reduced() -> bool {
    REDUCE.load(Ordering::Relaxed)
}

/// Follows the system's "Reduce motion" (read at launch), here and in GPUI's own animations;
/// with `LIGHTAIR_UI_FRAMES` set, logs how often the views drew each second they drew at all.
pub fn init(cx: &mut App) {
    let reduce = system_reduces_motion();
    REDUCE.store(reduce, Ordering::Relaxed);
    cx.set_reduce_motion(reduce);
    if std::env::var_os("LIGHTAIR_UI_FRAMES").is_some() {
        cx.background_executor()
            .spawn(async {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let counts: Vec<String> = DRAWN
                        .iter()
                        .zip(VIEWS)
                        .filter_map(|(n, name)| match n.swap(0, Ordering::Relaxed) {
                            0 => None,
                            n => Some(format!("{name} {n}")),
                        })
                        .collect();
                    if !counts.is_empty() {
                        tracing::info!("UI frames/s: {}", counts.join(", "));
                    }
                }
            })
            .detach();
    }
}

/// The views counted by [`drawn`].
const VIEWS: [&str; 6] = ["window", "hierarchy", "scenes", "canvas", "inspector", "assets"];
static DRAWN: [std::sync::atomic::AtomicU32; 6] = [const { std::sync::atomic::AtomicU32::new(0) }; 6];

/// A view drew (one of [`VIEWS`], by index): counted for the at-rest check (`LIGHTAIR_UI_FRAMES`).
pub fn drawn(view: usize) {
    if let Some(n) = DRAWN.get(view) {
        n.fetch_add(1, Ordering::Relaxed);
    }
}

fn system_reduces_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject, Bool};
        let Some(class) = AnyClass::get(c"NSWorkspace") else { return false };
        unsafe {
            let workspace: *mut AnyObject = msg_send![class, sharedWorkspace];
            if workspace.is_null() {
                return false;
            }
            let reduce: Bool = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
            reduce.as_bool()
        }
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// A number easing toward a target: a section's height, how far a row is shown, a knob's place.
/// It's at rest unless its target changed less than its duration ago.
#[derive(Clone, Copy, Debug)]
pub struct Eased {
    from: f32,
    to: f32,
    start: Option<Instant>,
    duration: Duration,
    curve: Curve,
}

impl Eased {
    /// At rest at `value`; it travels in [`BASE`] time, [`Curve::InOut`].
    pub const fn new(value: f32) -> Self {
        Self { from: value, to: value, start: None, duration: BASE, curve: Curve::InOut }
    }

    /// This duration and curve from now on.
    pub const fn with(mut self, duration: Duration, curve: Curve) -> Self {
        self.duration = duration;
        self.curve = curve;
        self
    }

    fn progress(&self, now: Instant) -> f32 {
        match self.start {
            Some(s) if !self.duration.is_zero() => {
                (now.saturating_duration_since(s).as_secs_f32() / (self.duration.as_secs_f32() * slowed())).min(1.0)
            }
            _ => 1.0,
        }
    }

    /// Where it is at `now`.
    pub fn value(&self, now: Instant) -> f32 {
        self.from + (self.to - self.from) * self.curve.at(self.progress(now))
    }

    /// It's still on its way at `now` (the view showing it needs another frame).
    pub fn moving(&self, now: Instant) -> bool {
        self.start.is_some() && self.progress(now) < 1.0
    }

    /// Heads for `to` from wherever it is now (straight there when the system reduces motion),
    /// and says where it is.
    pub fn toward(&mut self, to: f32, now: Instant) -> f32 {
        if reduced() {
            self.jump(to);
        } else if to != self.to {
            *self = Self { from: self.value(now), to, start: Some(now), ..*self };
        }
        self.value(now)
    }

    /// At `to` at once, at rest (direct manipulation: a drag, a resize, a new subject).
    pub fn jump(&mut self, to: f32) {
        *self = Self { from: to, to, start: None, ..*self };
    }
}

/// Eased values by key (one per section, per row, per folder), each made at rest at its first
/// target the first time it's asked for.
pub struct EasedMap<K> {
    values: HashMap<K, Eased>,
    style: Eased,
}

impl<K: Eq + Hash> Default for EasedMap<K> {
    fn default() -> Self {
        Self::new(BASE, Curve::InOut)
    }
}

impl<K: Eq + Hash> EasedMap<K> {
    /// New values travel in `duration`, along `curve`.
    pub fn new(duration: Duration, curve: Curve) -> Self {
        Self { values: HashMap::new(), style: Eased::new(0.0).with(duration, curve) }
    }

    /// `key`'s value heading for `to` (at rest there if it's new), and where it is now.
    pub fn toward(&mut self, key: K, to: f32, now: Instant) -> f32 {
        let style = self.style;
        self.values.entry(key).or_insert_with(|| Eased { from: to, to, ..style }).toward(to, now)
    }

    /// `key`'s value, if it has one.
    pub fn get(&self, key: &K) -> Option<&Eased> {
        self.values.get(key)
    }

    /// `key`'s value made at rest at `to` (made if it's new).
    pub fn jump(&mut self, key: K, to: f32) {
        let style = self.style;
        self.values.entry(key).or_insert(style).jump(to);
    }

    /// Any value is still on its way.
    pub fn moving(&self, now: Instant) -> bool {
        self.values.values().any(|v| v.moving(now))
    }

    /// Keeps only the values `keep` says yes to.
    pub fn retain(&mut self, mut keep: impl FnMut(&K, &Eased) -> bool) {
        self.values.retain(|k, v| keep(k, v));
    }

    /// Forgets every value: they start again at rest.
    pub fn clear(&mut self) {
        self.values.clear();
    }
}

/// `element` fades in (and rises 4 px, drawn offset so nothing around it moves) over [`FAST`] when it first appears, and each time `id`
/// changes: a page's content after a tab or subject switch, a row just added, a popover's body.
/// GPUI asks for frames only during those 120 ms, and none when the system reduces motion.
/// For an element in the flow only (it's drawn `relative`); an absolute one takes [`fade_in`].
pub fn appear<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(id, Animation::new(played(FAST)).with_easing(|t| Curve::Out.at(t)), |el, t| {
        el.opacity(t).relative().top(px(4.0 * (1.0 - t)))
    })
}

/// [`appear`] without the rise: for content that must not move (a panel's whole body).
pub fn fade_in<E: IntoElement + Styled + 'static>(id: impl Into<ElementId>, element: E) -> AnimationElement<E> {
    element.with_animation(id, Animation::new(played(FAST)).with_easing(|t| Curve::Out.at(t)), |el, t| el.opacity(t))
}

thread_local! {
    static REMEMBERED: std::cell::RefCell<HashMap<ElementId, Eased>> = std::cell::RefCell::new(HashMap::new());
}

/// The eased value kept for `id` (an element that has no state of its own: a switch), heading
/// for `to` (at rest there the first time it's seen).
pub fn remembered(id: &ElementId, to: f32, now: Instant) -> Eased {
    REMEMBERED.with(|r| {
        let mut r = r.borrow_mut();
        let eased = r.entry(id.clone()).or_insert_with(|| Eased::new(to).with(FAST, Curve::Out));
        eased.toward(to, now);
        *eased
    })
}

/// An empty element that keeps the view drawing it drawing, frame after frame, while `moving`,
/// and asks for nothing once it's false: for views that can't reach the window to ask
/// (`Window::request_animation_frame`) themselves. Put it anywhere in what the view draws.
pub fn ticking(moving: bool) -> AnyElement {
    if moving {
        div()
            .with_animation("motion-ticking", Animation::new(Duration::from_secs(1)).repeat(), |d, _| d)
            .into_any_element()
    } else {
        div().into_any_element()
    }
}

/// Mixes two colours: `a` at 0, `b` at 1 (through their RGB, so grey to green stays clean).
pub fn mix_color(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: m(a.a, b.a) }.into()
}

/// A sheet over the window (its scrim and its panel) fading in over [`SLOW`] as it opens. It
/// closes at once: what closes is out of the way of what comes next.
pub fn sheet(id: &'static str, overlay: AnyElement) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(overlay)
        .with_animation(id, Animation::new(played(SLOW)).with_easing(|t| Curve::Out.at(t)), |d, t| d.opacity(t))
        .into_any_element()
}
