//! Lightair's scrollbar: a thin thumb at the right edge of an area that scrolls up and down,
//! shown while the pointer is over the area (at once, no fade-in) or the thumb is dragged, and
//! fading out when the pointer leaves. It only shows when there's more than fits. Drag the thumb
//! to scroll; a press on the bar beside it jumps there.
//!
//! It draws over the area without taking any room: put it inside the scrolling element, which
//! tracks the same [`ScrollHandle`] (it's drawn after the area's rows, wherever it's added). The element's own handle and the bar's
//! state are kept by key, so an area made anew each frame keeps its place:
//!
//! ```ignore
//! div().id("library-list").scroll_y("library-list")      // a handle of its own
//! div().id("x").track_scroll(&h).overflow_y_scroll().child(ui::scroll_bar("x", &h))
//! ```
//!
//! At rest it asks for no frames: only while it fades out, and it redraws its view when the
//! pointer comes or goes, or while the thumb is dragged.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::*;

use super::motion::{BASE, Curve, Eased, FAST};

/// How wide the thumb is drawn, how far from the area's edge, and the least it's drawn long.
const THUMB_W: f32 = 6.0;
const INSET: f32 = 2.0;
const MIN_LEN: f32 = 24.0;
/// How wide the bar takes presses (and the pointer) at the area's edge.
const HIT_W: f32 = 12.0;

/// One area's bar between frames.
struct Bar {
    hovered: bool,
    over_thumb: bool,
    /// Dragging the thumb: where on it it was taken (px down from its top).
    grab: Option<f32>,
    /// How much it shows (0..1): at once when it's wanted, fading out when not.
    shown: Eased,
    /// How strongly the thumb is drawn: stronger under the pointer or while dragged.
    strong: Eased,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            hovered: false,
            over_thumb: false,
            grab: None,
            shown: Eased::new(0.0).with(BASE, Curve::Out),
            strong: Eased::new(0.0).with(FAST, Curve::Out),
        }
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

fn bar_state(window: &Window, key: &SharedString) -> Rc<RefCell<Bar>> {
    let id = Some(window.window_handle().window_id());
    BARS.with(|b| b.borrow_mut().entry((id, key.clone())).or_default().clone())
}

/// Where the thumb goes in the bar: its top and length (window px).
fn thumb(view: Bounds<Pixels>, max: f32, offset: f32) -> (f32, f32) {
    let top = f32::from(view.top()) + INSET;
    let track = (f32::from(view.size.height) - INSET * 2.0).max(1.0);
    let h = f32::from(view.size.height);
    let len = (track * h / (h + max)).clamp(MIN_LEN.min(track), track);
    let along = if max > 0.0 { (-offset / max).clamp(0.0, 1.0) } else { 0.0 };
    (top + (track - len) * along, len)
}

/// The scroll offset that puts the thumb's top at window y `thumb_top`.
fn offset_for(view: Bounds<Pixels>, max: f32, thumb_top: f32) -> f32 {
    let top = f32::from(view.top()) + INSET;
    let track = (f32::from(view.size.height) - INSET * 2.0).max(1.0);
    let h = f32::from(view.size.height);
    let len = (track * h / (h + max)).clamp(MIN_LEN.min(track), track);
    let room = (track - len).max(1.0);
    -(((thumb_top - top) / room).clamp(0.0, 1.0) * max)
}

/// What the bar laid out for a frame.
struct Laid {
    view: Bounds<Pixels>,
    max: f32,
    area: Hitbox,
    bar: Option<Hitbox>,
}

/// Lightair's scrollbar over the area that `handle` tracks (put it inside that area). `key`
/// keeps its state between frames: one per area.
pub fn scroll_bar(key: impl Into<SharedString>, handle: &ScrollHandle) -> impl IntoElement {
    let key: SharedString = key.into();
    let handle = handle.clone();
    let paint_handle = handle.clone();
    let bar = canvas(
        move |_, window, _| {
            let view = handle.bounds();
            let max = f32::from(handle.max_offset().y);
            if max < 1.0 || view.size.height < px(MIN_LEN) {
                return None;
            }
            // the whole area, for the pointer being over it (blocking nothing under it)
            let area = window.insert_hitbox(view, HitboxBehavior::Normal);
            let shown = bar_state(window, &key).borrow().shown.value(Instant::now()) > 0.0;
            // the bar at its edge, taking presses while it shows
            let bar = shown.then(|| {
                let b = Bounds::new(point(view.right() - px(HIT_W), view.top()), size(px(HIT_W), view.size.height));
                window.insert_hitbox(b, HitboxBehavior::BlockMouse)
            });
            Some((key, Laid { view, max, area, bar }))
        },
        move |_, laid, window, cx| {
            let Some((key, laid)) = laid else { return };
            let handle = paint_handle;
            let state = bar_state(window, &key);
            let now = Instant::now();
            let view_id = window.current_view();
            let offset = f32::from(handle.offset().y);
            let (top, len) = thumb(laid.view, laid.max, offset);
            let x = f32::from(laid.view.right()) - INSET - THUMB_W;
            {
                let mut s = state.borrow_mut();
                s.hovered = laid.area.is_hovered(window);
                let wanted = s.hovered || s.grab.is_some();
                // at once when wanted; fading out when not
                if wanted {
                    s.shown.jump(1.0);
                } else {
                    s.shown.toward(0.0, now);
                }
                let strong = if s.over_thumb || s.grab.is_some() { 1.0 } else { 0.0 };
                s.strong.toward(strong, now);
                let (shown, strong) = (s.shown.value(now), s.strong.value(now));
                if shown > 0.0 {
                    let colour = super::tok::text_secondary();
                    let a = shown * (0.45 + 0.35 * strong);
                    window.paint_quad(
                        fill(Bounds::new(point(px(x), px(top)), size(px(THUMB_W), px(len))), colour.opacity(a))
                            .corner_radii(px(THUMB_W / 2.0)),
                    );
                }
                if s.shown.moving(now) || s.strong.moving(now) {
                    window.request_animation_frame();
                }
            }
            if let Some(bar) = &laid.bar {
                window.set_cursor_style(CursorStyle::Arrow, bar);
            }
            let (view, max) = (laid.view, laid.max);
            // the pointer coming or going, over the thumb, or dragging it
            window.on_mouse_event({
                let state = state.clone();
                let handle = handle.clone();
                let area = laid.area.clone();
                move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let mut s = state.borrow_mut();
                    let mut redraw = false;
                    if let Some(grab) = s.grab {
                        let y = offset_for(view, max, f32::from(ev.position.y) - grab);
                        handle.set_offset(point(handle.offset().x, px(y)));
                        redraw = true;
                    }
                    let hovered = area.is_hovered(window);
                    let over = {
                        let (top, len) = thumb(view, max, f32::from(handle.offset().y));
                        let (px_, py) = (f32::from(ev.position.x), f32::from(ev.position.y));
                        px_ >= f32::from(view.right()) - HIT_W
                            && px_ <= f32::from(view.right())
                            && py >= top
                            && py <= top + len
                    };
                    if hovered != s.hovered || over != s.over_thumb {
                        s.hovered = hovered;
                        s.over_thumb = over;
                        redraw = true;
                    }
                    if redraw {
                        cx.notify(view_id);
                    }
                }
            });
            // a press on the bar: on the thumb, it's taken; beside it, the thumb jumps there
            if let Some(bar) = laid.bar.clone() {
                window.on_mouse_event({
                    let state = state.clone();
                    let handle = handle.clone();
                    move |ev: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left || !bar.is_hovered(window) {
                            return;
                        }
                        let (top, len) = thumb(view, max, f32::from(handle.offset().y));
                        let y = f32::from(ev.position.y);
                        let grab = if y >= top && y <= top + len {
                            y - top
                        } else {
                            let grab = len / 2.0;
                            handle.set_offset(point(handle.offset().x, px(offset_for(view, max, y - grab))));
                            grab
                        };
                        state.borrow_mut().grab = Some(grab);
                        cx.stop_propagation();
                        cx.notify(view_id);
                    }
                });
            }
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
            let _ = cx;
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_0();
    // drawn after everything else in the window (over the area's rows, whatever order it was
    // added in; its presses taken first), clipped where it was put (an area inside another
    // that scrolls draws only what shows of it)
    let mut bar = Some(bar.into_any_element());
    canvas(
        move |bounds, window, _| {
            if let Some(bar) = bar.take() {
                let mask = window.content_mask();
                window.defer_draw(bar, bounds.origin, 0, Some(mask));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_0()
}

/// An element that scrolls up and down with Lightair's scrollbar over it.
pub trait ScrollY: StatefulInteractiveElement + ParentElement + Sized {
    /// Scrolls up and down (`overflow_y_scroll`) with Lightair's scrollbar, its handle kept for
    /// `key` (one per area; [`scroll_handle`] gives it).
    fn scroll_y(self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        let handle = scroll_handle(key.clone());
        self.track_scroll(&handle).overflow_y_scroll().child(scroll_bar(key, &handle))
    }

    /// Scrolls up and down with Lightair's scrollbar, tracking `handle` (an area that
    /// scrolls itself to a row, say).
    fn scroll_y_with(self, key: impl Into<SharedString>, handle: &ScrollHandle) -> Self {
        self.track_scroll(handle).overflow_y_scroll().child(scroll_bar(key, handle))
    }
}

impl<E: StatefulInteractiveElement + ParentElement> ScrollY for E {}
