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

use gpui_kit::prelude::FluentBuilder;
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


/// The system asks for less motion: values go straight to where they're going.
pub fn reduced() -> bool {
    REDUCE.load(Ordering::Relaxed)
}

/// Follows the system's "Reduce motion" (read at launch and again whenever the system's
/// accessibility display options change, on macOS), here and in GPUI's own animations;
/// with `LIGHTAIR_UI_FRAMES` set, logs how often the views drew each second they drew at all.
pub fn init(cx: &mut App) {
    let reduce = system_reduces_motion();
    REDUCE.store(reduce, Ordering::Relaxed);
    cx.set_reduce_motion(reduce);
    #[cfg(target_os = "macos")]
    watch_system_reduce_motion(cx);
    // Windows: `SPI_GETCLIENTAREAANIMATION` needs the `windows` crate's
    // `Win32_UI_WindowsAndMessaging` feature, which lightair-app doesn't enable yet; until then
    // the setting is not read there.
    if counting() {
        #[cfg(target_os = "macos")]
        busy::watch();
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
                    #[cfg(target_os = "macos")]
                    busy::log();
                }
            })
            .detach();
    }
}

/// Whether this copy counts what the window does (`LIGHTAIR_UI_FRAMES`).
pub fn counting() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("LIGHTAIR_UI_FRAMES").is_some());
    *ON
}

/// How long the main thread works each time it wakes (a window's draw, an event, a timer), from
/// its run loop: the UI's frame time, with `LIGHTAIR_UI_FRAMES` set.
#[cfg(target_os = "macos")]
mod busy {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::Instant;

    /// `kCFRunLoopBeforeWaiting`, `kCFRunLoopAfterWaiting`.
    const BEFORE: usize = 1 << 5;
    const AFTER: usize = 1 << 6;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopCommonModes: *const c_void;
        fn CFRunLoopGetMain() -> *mut c_void;
        fn CFRunLoopObserverCreate(
            allocator: *const c_void,
            activities: usize,
            repeats: u8,
            order: isize,
            call: extern "C" fn(*mut c_void, usize, *mut c_void),
            context: *mut c_void,
        ) -> *mut c_void;
        fn CFRunLoopAddObserver(run_loop: *mut c_void, observer: *mut c_void, mode: *const c_void);
    }

    /// When it last woke, and the milliseconds of each stretch of work this second.
    static WORK: Mutex<(Option<Instant>, Vec<f32>)> = Mutex::new((None, Vec::new()));

    extern "C" fn turned(_: *mut c_void, activity: usize, _: *mut c_void) {
        let mut w = WORK.lock().unwrap_or_else(|e| e.into_inner());
        if activity == AFTER {
            w.0 = Some(Instant::now());
        } else if let Some(t) = w.0.take() {
            w.1.push(t.elapsed().as_secs_f32() * 1000.0);
        }
    }

    pub(super) fn watch() {
        // SAFETY: the main run loop lives as long as the process; the observer is kept by it, and
        // its callback has no context.
        unsafe {
            let observer = CFRunLoopObserverCreate(std::ptr::null(), BEFORE | AFTER, 1, 0, turned, std::ptr::null_mut());
            if !observer.is_null() {
                CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
            }
        }
    }

    pub(super) fn log() {
        let mut ms = std::mem::take(&mut WORK.lock().unwrap_or_else(|e| e.into_inner()).1);
        ms.sort_by(f32::total_cmp);
        let Some(longest) = ms.last() else { return };
        tracing::info!(
            wakes = ms.len(),
            busy_ms = format!("{:.1}", ms.iter().sum::<f32>()),
            longest_ms = format!("{longest:.1}"),
            over_8 = ms.iter().filter(|m| **m > 8.0).count(),
            "UI thread"
        );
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

/// Reads the system's "Reduce motion" again whenever macOS says the accessibility display
/// options changed, and applies it here and to GPUI.
#[cfg(target_os = "macos")]
fn watch_system_reduce_motion(cx: &mut App) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    let (changed, mut changes) = futures_channel::mpsc::unbounded::<()>();
    let block = block2::RcBlock::new(move |_: *mut AnyObject| {
        let _ = changed.unbounded_send(());
    });
    let Some(class) = AnyClass::get(c"NSWorkspace") else { return };
    unsafe {
        let workspace: *mut AnyObject = msg_send![class, sharedWorkspace];
        if workspace.is_null() {
            return;
        }
        let center: *mut AnyObject = msg_send![workspace, notificationCenter];
        let name = NSString::from_str("NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification");
        let _observer: *mut AnyObject = msg_send![
            center,
            addObserverForName: &*name,
            object: std::ptr::null_mut::<AnyObject>(),
            queue: std::ptr::null_mut::<AnyObject>(),
            usingBlock: &*block
        ];
    }
    // the centre copies the block and keeps it for the life of the app
    std::mem::forget(block);
    cx.spawn(async move |cx| {
        use futures_util::StreamExt;
        while changes.next().await.is_some() {
            let reduce = system_reduces_motion();
            if reduce != REDUCE.swap(reduce, Ordering::Relaxed) {
                cx.update(|cx| cx.set_reduce_motion(reduce));
            }
        }
    })
    .detach();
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

/// A revealed block's natural height and how much of it is shown.
type Reveal = (Option<f32>, Option<Eased>);

thread_local! {
    /// Each revealed block's natural height and how much of it is shown ([`reveal`]).
    static REVEALS: std::cell::RefCell<HashMap<&'static str, Reveal>> = Default::default();
}

/// A block in a column whose gap is `gap` that grows open when `shown` and shrinks shut when it
/// isn't, to the height it measures as it's laid out (it takes the gap above it with it). A block
/// shown from the start is just there. `id` names it app-wide.
pub fn reveal(id: &'static str, gap: f32, shown: bool, content: impl FnOnce() -> Div) -> AnyElement {
    let now = Instant::now();
    let (natural, eased) = REVEALS.with(|r| r.borrow().get(id).copied().unwrap_or((None, None)));
    // a block shown from the start isn't held to a height until it's been measured
    let first = shown && eased.is_none();
    let target = if shown { natural.unwrap_or(0.0) } else { 0.0 };
    let mut eased = eased.unwrap_or(Eased::new(target));
    let height = eased.toward(target, now);
    let moving = eased.moving(now);
    REVEALS.with(|r| r.borrow_mut().insert(id, (natural, if first { None } else { Some(eased) })));
    let built = shown || moving || height > 0.5;
    div()
        .flex()
        .flex_col()
        .mt(px(-gap))
        .when(!first, |d| d.h(px(height)).overflow_hidden())
        .on_children_prepainted(move |bounds, window, _| {
            let Some(b) = bounds.first() else { return };
            let measured = f32::from(b.size.height);
            REVEALS.with(|r| {
                let mut r = r.borrow_mut();
                let entry = r.entry(id).or_insert((None, None));
                if entry.0.is_none_or(|n| (n - measured).abs() > 0.5) {
                    entry.0 = Some(measured);
                    if entry.1.is_none() && shown {
                        entry.1 = Some(Eased::new(measured));
                    }
                    window.request_animation_frame();
                }
            });
        })
        // the gap on a wrapper: on the content itself it would replace the content's own padding
        .when(built, |d| d.child(div().flex_none().pt(px(gap)).child(content())))
        .child(div().absolute().child(ticking(moving)))
        .into_any_element()
}

/// Forgets what [`reveal`] knew of these blocks: shown next time, they're just there (a sheet's
/// new step).
pub fn forget_reveals(ids: &[&str]) {
    REVEALS.with(|r| r.borrow_mut().retain(|k, _| !ids.contains(k)));
}

/// Mixes two colours: `a` at 0, `b` at 1 (through their RGB, so grey to green stays clean).
pub fn mix_color(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let m = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: m(a.a, b.a) }.into()
}


#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{BASE, Curve, Eased, EasedMap, slowed};

    fn run() -> Duration {
        BASE.mul_f32(slowed())
    }

    #[test]
    fn a_new_value_is_at_rest() {
        let now = Instant::now();
        let e = Eased::new(3.0);
        assert_eq!(e.value(now), 3.0);
        assert!(!e.moving(now));
    }

    #[test]
    fn it_travels_from_its_start_to_its_target_and_stops() {
        let t0 = Instant::now();
        let mut e = Eased::new(10.0);
        assert_eq!(e.toward(20.0, t0), 10.0);
        assert!(e.moving(t0));
        let mid = e.value(t0 + run() / 2);
        assert!(mid > 10.0 && mid < 20.0, "partway is between, got {mid}");
        assert!(e.moving(t0 + run() / 2));
        let end = t0 + run();
        assert_eq!(e.value(end), 20.0);
        assert!(!e.moving(end));
    }

    #[test]
    fn retargeting_midway_starts_from_where_it_is() {
        let t0 = Instant::now();
        let mut e = Eased::new(0.0);
        e.toward(10.0, t0);
        let t1 = t0 + run() / 2;
        let here = e.value(t1);
        assert_eq!(e.toward(0.0, t1), here);
        let later = e.value(t1 + run() / 10);
        assert!(later < here && later > 0.0, "heads back from {here}, got {later}");
    }

    #[test]
    fn asking_for_the_same_target_again_does_not_restart_it() {
        let t0 = Instant::now();
        let mut e = Eased::new(0.0);
        e.toward(10.0, t0);
        let t1 = t0 + run() / 2;
        let before = e.value(t1);
        assert_eq!(e.toward(10.0, t1), before);
        assert_eq!(e.value(t0 + run()), 10.0);
    }

    #[test]
    fn jump_puts_it_at_the_target_at_rest() {
        let t0 = Instant::now();
        let mut e = Eased::new(0.0);
        e.toward(10.0, t0);
        e.jump(7.0);
        assert_eq!(e.value(t0), 7.0);
        assert!(!e.moving(t0));
    }

    #[test]
    fn a_curve_runs_from_zero_to_one_without_going_backwards() {
        for curve in [Curve::Out, Curve::InOut] {
            assert_eq!(curve.at(0.0), 0.0);
            assert_eq!(curve.at(1.0), 1.0);
            let mut last = 0.0;
            for i in 1..=100 {
                let v = curve.at(i as f32 / 100.0);
                assert!(v >= last, "{curve:?} went back at step {i}");
                last = v;
            }
        }
    }

    #[test]
    fn a_new_key_starts_at_rest_at_its_first_target() {
        let now = Instant::now();
        let mut map = EasedMap::<u32>::default();
        assert_eq!(map.toward(1, 5.0, now), 5.0);
        assert!(!map.moving(now));
        assert_eq!(map.get(&1).unwrap().value(now), 5.0);
    }

    #[test]
    fn retain_and_clear_forget_keys() {
        let now = Instant::now();
        let mut map = EasedMap::<u32>::default();
        map.toward(1, 1.0, now);
        map.toward(2, 2.0, now);
        map.retain(|k, _| *k == 2);
        assert!(map.get(&1).is_none() && map.get(&2).is_some());
        map.clear();
        assert!(map.get(&2).is_none());
    }
}
