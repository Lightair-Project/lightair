//! Lightair's scrollbar: a thin thumb at the right edge of an area that scrolls up and down (at
//! the bottom edge for one that scrolls sideways). It shows only while the pointer is on the
//! bar, its strip at that edge, or the thumb is being dragged: at once (no fade-in), fading out
//! once the pointer leaves. Nothing shows when everything fits. Drag the thumb to scroll; a press
//! on the bar beside the thumb brings the thumb there and drags it from there.
//!
//! It draws over the area without taking room or changing its layout: it's a child of the
//! scrolling element and reads that element's [`ScrollHandle`] (its size, how far it can scroll,
//! where it is). It's drawn after everything else in the window and clipped where it was put, so
//! it's over the area's rows wherever it was added, and an area inside another that scrolls
//! shows only what's visible of its bar. Areas keep their handle and their bar's state by key:
//!
//! ```ignore
//! div().id("library-list").scroll_y("library-list")             // a handle of its own
//! div().id("x").scroll_y_with("x", &handle)                      // one the view keeps
//! div().id("tabs").scroll_x("tabs")                              // sideways
//! ```
//!
//! At rest it asks for no frames. It redraws its view only when the pointer comes onto the bar
//! or leaves it, moves onto or off the thumb, or drags it, and asks for frames only while it
//! fades or its thumb eases.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::*;

use super::motion::{BASE, Curve, Eased, FAST};

/// How wide the thumb is drawn (at rest; under the pointer or dragged), how far from the area's
/// edge, and the least it's drawn long.
const THUMB_W: f32 = 6.0;
const THUMB_W_HOT: f32 = 8.0;
const INSET: f32 = 2.0;
const MIN_LEN: f32 = 24.0;
/// How wide the bar's strip is at the area's edge: where the pointer shows it and presses go.
const HIT_W: f32 = 12.0;

/// One area's bar between frames.
struct Bar {
    /// The pointer on the bar's strip.
    on_bar: bool,
    /// The pointer on the thumb.
    on_thumb: bool,
    /// Dragging the thumb: how far along it it was taken (px from its start).
    grab: Option<f32>,
    /// How much it shows (0..1): at once when it's wanted, fading out when not.
    shown: Eased,
    /// How strongly and how wide the thumb is drawn (0..1): more under the pointer or dragged.
    hot: Eased,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            on_bar: false,
            on_thumb: false,
            grab: None,
            shown: Eased::new(0.0).with(BASE, Curve::Out),
            hot: Eased::new(0.0).with(FAST, Curve::Out),
        }
    }
}

impl Bar {
    fn wanted(&self) -> bool {
        self.on_bar || self.grab.is_some()
    }
}

type Key = (Option<WindowId>, SharedString);

thread_local! {
    static HANDLES: RefCell<HashMap<SharedString, ScrollHandle>> = RefCell::new(HashMap::new());
    static BARS: RefCell<HashMap<Key, Rc<RefCell<Bar>>>> = RefCell::new(HashMap::new());
}

/// The scroll handle kept for `key` (made the first time it's asked for).
pub fn scroll_handle(key: impl Into<SharedString>) -> ScrollHandle {
    HANDLES.with(|h| h.borrow_mut().entry(key.into()).or_default().clone())
}

/// A bar's state, by key, in this window (a panel moved to a window of its own starts afresh).
fn bar_state(window: &Window, key: &SharedString) -> Rc<RefCell<Bar>> {
    let id = Some(window.window_handle().window_id());
    BARS.with(|b| b.borrow_mut().entry((id, key.clone())).or_default().clone())
}

/// Which way an area scrolls: up and down (the bar at its right edge) or sideways (at its
/// bottom edge).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Y,
    X,
}

impl Axis {
    /// `p`'s coordinate along the axis.
    fn along(self, p: Point<Pixels>) -> f32 {
        f32::from(if self == Axis::Y { p.y } else { p.x })
    }

    /// The area's start and length along the axis.
    fn span(self, view: Bounds<Pixels>) -> (f32, f32) {
        match self {
            Axis::Y => (f32::from(view.top()), f32::from(view.size.height)),
            Axis::X => (f32::from(view.left()), f32::from(view.size.width)),
        }
    }

    /// The strip at the area's edge, `w` across.
    fn strip(self, view: Bounds<Pixels>, w: f32) -> Bounds<Pixels> {
        match self {
            Axis::Y => Bounds::new(point(view.right() - px(w), view.top()), size(px(w), view.size.height)),
            Axis::X => Bounds::new(point(view.left(), view.bottom() - px(w)), size(view.size.width, px(w))),
        }
    }

    /// `offset` with its coordinate along the axis set to `v`.
    fn with(self, offset: Point<Pixels>, v: f32) -> Point<Pixels> {
        if self == Axis::Y { point(offset.x, px(v)) } else { point(px(v), offset.y) }
    }
}

/// The bar's geometry for an area `view`, scrolling `max` px at most along `axis`.
#[derive(Clone, Copy)]
struct Track {
    axis: Axis,
    view: Bounds<Pixels>,
    max: f32,
    /// Where the track starts, how long it is, how long the thumb is (window px, along).
    start: f32,
    len: f32,
    thumb: f32,
}

impl Track {
    fn new(axis: Axis, view: Bounds<Pixels>, max: f32) -> Self {
        let (start, shown) = axis.span(view);
        let len = (shown - INSET * 2.0).max(1.0);
        let thumb = (len * shown / (shown + max)).clamp(MIN_LEN.min(len), len);
        Self { axis, view, max, start: start + INSET, len, thumb }
    }

    /// Where the thumb starts for a scroll `offset` (GPUI's: 0 at the start, less below it).
    fn thumb_at(&self, offset: Point<Pixels>) -> f32 {
        let along = (-self.axis.along(offset) / self.max).clamp(0.0, 1.0);
        self.start + (self.len - self.thumb) * along
    }

    /// The scroll offset (along the axis) that puts the thumb's start at `at`.
    fn offset_for(&self, at: f32) -> f32 {
        let room = (self.len - self.thumb).max(1.0);
        -(((at - self.start) / room).clamp(0.0, 1.0) * self.max)
    }

    /// `p` is on the thumb (within the strip).
    fn on_thumb(&self, p: Point<Pixels>, offset: Point<Pixels>) -> bool {
        let (at, a) = (self.axis.along(p), self.thumb_at(offset));
        self.axis.strip(self.view, HIT_W).contains(&p) && at >= a && at <= a + self.thumb
    }
}

/// Where a bar reads an area's scrolling from, and moves it: a GPUI [`ScrollHandle`], or a view
/// that scrolls its own way (the Editor's timeline). Offsets are GPUI's: 0 at the start, less
/// than nothing further on.
pub trait ScrollSource: Clone + 'static {
    /// The area that shows (window px).
    fn bounds(&self, cx: &App) -> Bounds<Pixels>;
    /// How far it can scroll, each way.
    fn max_offset(&self, cx: &App) -> Point<Pixels>;
    /// How far it's scrolled.
    fn offset(&self, cx: &App) -> Point<Pixels>;
    /// Scrolls it there (and has it drawn again).
    fn set_offset(&self, offset: Point<Pixels>, cx: &mut App);
}

impl ScrollSource for ScrollHandle {
    fn bounds(&self, _: &App) -> Bounds<Pixels> {
        ScrollHandle::bounds(self)
    }

    fn max_offset(&self, _: &App) -> Point<Pixels> {
        ScrollHandle::max_offset(self)
    }

    fn offset(&self, _: &App) -> Point<Pixels> {
        ScrollHandle::offset(self)
    }

    fn set_offset(&self, offset: Point<Pixels>, _: &mut App) {
        ScrollHandle::set_offset(self, offset)
    }
}

/// Lightair's scrollbar over the area that `handle` tracks, up and down (put it inside that
/// area). `key` keeps its state between frames: one per area.
pub fn scroll_bar(key: impl Into<SharedString>, handle: &ScrollHandle) -> impl IntoElement {
    bar(key.into(), handle.clone(), Axis::Y)
}

/// Lightair's scrollbar over the area that `handle` tracks, sideways (at its bottom edge).
pub fn scroll_bar_x(key: impl Into<SharedString>, handle: &ScrollHandle) -> impl IntoElement {
    bar(key.into(), handle.clone(), Axis::X)
}

/// Lightair's scrollbar over an area that scrolls its own way, up and down (`sideways`: at its
/// bottom edge).
pub fn scroll_bar_for(key: impl Into<SharedString>, source: impl ScrollSource, sideways: bool) -> impl IntoElement {
    bar(key.into(), source, if sideways { Axis::X } else { Axis::Y })
}

fn bar<S: ScrollSource>(key: SharedString, handle: S, axis: Axis) -> Clipped {
    let key: SharedString = if axis == Axis::X { format!("{key}#x").into() } else { key };
    let paint_handle = handle.clone();
    let bar = canvas(
        // (deferred: after the area and everything in the window was laid out, so its handle
        // says this frame's size and reach)
        move |_, window, cx| {
            let view = handle.bounds(cx);
            let max = axis.along(handle.max_offset(cx));
            let track = Track::new(axis, view, max);
            if max < 1.0 || axis.span(view).1 < MIN_LEN {
                return None;
            }
            let state = bar_state(window, &key);
            let active = {
                let s = state.borrow();
                s.wanted() || s.shown.value(Instant::now()) > 0.0
            };
            // the strip: one hitbox, so the pointer on it is seen the same whether the bar
            // shows or not; while it shows, it takes the pointer from what's under it
            let behaviour = if active { HitboxBehavior::BlockMouseExceptScroll } else { HitboxBehavior::Normal };
            let strip = window.insert_hitbox(axis.strip(view, HIT_W), behaviour);
            Some((state, track, strip))
        },
        move |_, laid, window, cx| {
            let Some((state, track, strip)) = laid else { return };
            let handle = paint_handle;
            let now = Instant::now();
            let view_id = window.current_view();
            {
                let mut s = state.borrow_mut();
                s.on_bar = strip.is_hovered(window);
                s.on_thumb = s.on_bar && track.on_thumb(window.mouse_position(), handle.offset(cx));
                // at once when wanted; fading out when not
                if s.wanted() {
                    s.shown.jump(1.0);
                } else {
                    s.shown.toward(0.0, now);
                }
                let hot = if s.on_thumb || s.grab.is_some() { 1.0 } else { 0.0 };
                s.hot.toward(hot, now);
                let (shown, hot) = (s.shown.value(now), s.hot.value(now));
                if shown > 0.0 {
                    let w = THUMB_W + (THUMB_W_HOT - THUMB_W) * hot;
                    let edge = axis.strip(track.view, INSET + w);
                    let a = track.thumb_at(handle.offset(cx));
                    let rect = match axis {
                        Axis::Y => Bounds::new(point(edge.left(), px(a)), size(px(w), px(track.thumb))),
                        Axis::X => Bounds::new(point(px(a), edge.top()), size(px(track.thumb), px(w))),
                    };
                    let colour = super::tok::text_secondary().opacity(shown * (0.45 + 0.35 * hot));
                    window.paint_quad(fill(rect, colour).corner_radii(px(w / 2.0)));
                    window.set_cursor_style(CursorStyle::Arrow, &strip);
                }
                if s.shown.moving(now) || s.hot.moving(now) {
                    window.request_animation_frame();
                }
            }
            // the pointer onto the bar or off it, onto the thumb or off it, or dragging it
            window.on_mouse_event({
                let (state, handle, strip) = (state.clone(), handle.clone(), strip.clone());
                move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let mut s = state.borrow_mut();
                    let mut redraw = false;
                    if let Some(grab) = s.grab {
                        if ev.pressed_button == Some(MouseButton::Left) {
                            let v = track.offset_for(track.axis.along(ev.position) - grab);
                            let to = track.axis.with(handle.offset(cx), v);
                            handle.set_offset(to, cx);
                        } else {
                            // let go where this bar didn't hear it
                            s.grab = None;
                        }
                        redraw = true;
                    }
                    let on_bar = strip.is_hovered(window);
                    let on_thumb = on_bar && track.on_thumb(ev.position, handle.offset(cx));
                    if on_bar != s.on_bar || on_thumb != s.on_thumb {
                        s.on_bar = on_bar;
                        s.on_thumb = on_thumb;
                        redraw = true;
                    }
                    if redraw {
                        cx.notify(view_id);
                    }
                }
            });
            // a press on the bar: on the thumb, it's taken there; beside it, the thumb comes
            // under the pointer and is taken by its middle
            window.on_mouse_event({
                let (state, handle, strip) = (state.clone(), handle.clone(), strip.clone());
                move |ev: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left || !strip.is_hovered(window) {
                        return;
                    }
                    cx.stop_propagation();
                    let at = track.axis.along(ev.position);
                    let a = track.thumb_at(handle.offset(cx));
                    let grab = if at >= a && at <= a + track.thumb {
                        at - a
                    } else {
                        let grab = track.thumb / 2.0;
                        let to = track.axis.with(handle.offset(cx), track.offset_for(at - grab));
                        handle.set_offset(to, cx);
                        grab
                    };
                    let mut s = state.borrow_mut();
                    s.grab = Some(grab);
                    s.on_bar = true;
                    cx.notify(view_id);
                }
            });
            window.on_mouse_event({
                let state = state.clone();
                move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && ev.button == MouseButton::Left
                        && state.borrow_mut().grab.take().is_some()
                    {
                        cx.notify(view_id);
                    }
                }
            });
            // the pointer out of the window: off the bar
            window.on_mouse_event({
                let state = state.clone();
                move |_: &MouseExitEvent, phase, _, cx| {
                    let mut s = state.borrow_mut();
                    if phase == DispatchPhase::Bubble && s.grab.is_none() && (s.on_bar || s.on_thumb) {
                        s.on_bar = false;
                        s.on_thumb = false;
                        cx.notify(view_id);
                    }
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_0();
    Clipped { child: Some(bar.into_any_element()) }
}

/// GPUI's `deferred`, keeping the clip of the place it was put.
struct Clipped {
    child: Option<AnyElement>,
}

impl IntoElement for Clipped {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Clipped {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let child = self.child.as_mut().expect("laid out once");
        (child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        if let Some(child) = self.child.take() {
            let (offset, mask) = (window.element_offset(), window.content_mask());
            window.defer_draw(child, offset, 0, Some(mask));
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

/// An element that scrolls with Lightair's scrollbars over it.
pub trait ScrollY: StatefulInteractiveElement + ParentElement + Sized {
    /// Scrolls up and down (`overflow_y_scroll`) with Lightair's scrollbar, its handle kept for
    /// `key` (one per area; [`scroll_handle`] gives it).
    fn scroll_y(self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        let handle = scroll_handle(key.clone());
        self.scroll_y_with(key, &handle)
    }

    /// Scrolls up and down with Lightair's scrollbar, tracking `handle` (an area that
    /// scrolls itself to a row, say).
    fn scroll_y_with(self, key: impl Into<SharedString>, handle: &ScrollHandle) -> Self {
        self.track_scroll(handle).overflow_y_scroll().child(scroll_bar(key, handle))
    }

    /// Scrolls sideways (`overflow_x_scroll`) with Lightair's scrollbar at its bottom edge.
    fn scroll_x(self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        let handle = scroll_handle(key.clone());
        self.track_scroll(&handle).overflow_x_scroll().child(scroll_bar_x(key, &handle))
    }

    /// Scrolls both ways (`overflow_scroll`) with a scrollbar for each.
    fn scroll_xy(self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        let handle = scroll_handle(key.clone());
        self.track_scroll(&handle)
            .overflow_scroll()
            .child(scroll_bar(key.clone(), &handle))
            .child(scroll_bar_x(key, &handle))
    }
}

impl<E: StatefulInteractiveElement + ParentElement> ScrollY for E {}
