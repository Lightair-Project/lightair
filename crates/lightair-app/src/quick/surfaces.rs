//! Where Quick Record's pieces are drawn: each in a small window of its own that floats over
//! everything (`lightair_platform::overlay`), so only the piece that changed draws. A check puts
//! them all in one ordinary window instead (`check`).
//!
//! [`Quick::wanted`] says which pieces there are and where; [`sync`] makes it so. What the system
//! may answer by calling the toolkit back (showing, moving) is done in a task of its own, outside
//! any update.

use std::cell::RefCell;
use std::collections::HashMap;

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt;
use gpui_kit::*;
use lightair_platform::overlay::{Frame, Handle, Options, Overlay};
use lightair_platform::status_item::{Look, Row, StatusItem};

use super::Quick;

/// A piece, the ones further down in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Piece {
    /// The dimming over a display, by its place in the list of them.
    Shade(u8),
    /// The camera.
    Bubble,
    /// Its buttons.
    Tools,
    Count,
    Bar,
    /// How loud the microphone is, over its place in the bar.
    Level,
    Ask,
    Pill,
    /// The finished recordings.
    Cards,
    Notice,
    Menu,
}

impl Piece {
    fn order(self) -> u8 {
        match self {
            Piece::Shade(_) => 0,
            Piece::Bubble => 1,
            Piece::Tools => 2,
            Piece::Count => 3,
            Piece::Bar => 4,
            Piece::Level => 5,
            Piece::Ask => 6,
            Piece::Pill => 7,
            Piece::Cards => 8,
            Piece::Notice => 9,
            Piece::Menu => 10,
        }
    }

    /// Its bit in a [`Redraw`].
    pub const fn bit(self) -> u16 {
        1 << match self {
            Piece::Shade(_) => 0,
            Piece::Bubble => 1,
            Piece::Tools => 2,
            Piece::Count => 3,
            Piece::Bar => 4,
            Piece::Level => 5,
            Piece::Ask => 6,
            Piece::Pill => 7,
            Piece::Cards => 8,
            Piece::Notice => 9,
            Piece::Menu => 10,
        }
    }
}

/// These pieces show something else now ([`Piece::bit`]s).
pub struct Redraw(pub u16);

impl EventEmitter<Redraw> for Quick {}

/// Where a piece goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub piece: Piece,
    pub frame: Frame,
    /// The desktop's units to one of the interface's points there.
    pub unit: f64,
    /// It takes the keyboard as it comes.
    pub keys: bool,
}

/// How often each kind of piece drew, for the at-rest check (by its bit's place).
static DRAWN: [std::sync::atomic::AtomicU32; 11] = [const { std::sync::atomic::AtomicU32::new(0) }; 11];

pub fn drawn(piece: Piece) {
    DRAWN[piece.bit().trailing_zeros() as usize].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The draws since it was last asked, by kind.
#[cfg(feature = "test-hooks")]
pub fn take_drawn() -> Vec<(&'static str, u32)> {
    const NAMES: [&str; 11] =
        ["shade", "bubble", "tools", "count", "bar", "level", "ask", "pill", "cards", "notice", "menu"];
    NAMES
        .into_iter()
        .zip(&DRAWN)
        .map(|(name, n)| (name, n.swap(0, std::sync::atomic::Ordering::Relaxed)))
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// What's done outside an update.
enum Op {
    Adopt { id: WindowId, handle: Handle, options: Options, frame: Frame, keys: bool },
    Place(WindowId, Frame),
    Gone(WindowId),
    Look(Look),
    Rows(Vec<Row>),
    Tip(String),
}

struct Open {
    window: AnyWindowHandle,
    placed: Placed,
}

#[derive(Default)]
struct Surfaces {
    open: HashMap<Piece, Open>,
    ops: Option<UnboundedSender<Op>>,
}

thread_local! {
    static SURFACES: RefCell<Surfaces> = RefCell::default();
    /// The icon in the menu bar or by the clock.
    static ICON: RefCell<Option<StatusItem>> = const { RefCell::new(None) };
}

fn post(op: Op) {
    SURFACES.with_borrow(|s| {
        if let Some(ops) = &s.ops {
            let _ = ops.unbounded_send(op);
        }
    });
}

/// Starts the task that shows and moves windows. Once, at launch.
pub fn start(cx: &mut App) {
    let (ops, mut asked) = unbounded::<Op>();
    SURFACES.with_borrow_mut(|s| s.ops = Some(ops));
    cx.spawn(async move |_| {
        let mut overlays: HashMap<WindowId, Overlay> = HashMap::new();
        while let Some(op) = asked.next().await {
            match op {
                Op::Adopt { id, handle, options, frame, keys } => {
                    let Some(overlay) = Overlay::new(&handle, options) else { continue };
                    overlay.place(frame);
                    if keys {
                        overlay.focus();
                    } else {
                        overlay.show();
                    }
                    overlays.insert(id, overlay);
                }
                Op::Place(id, frame) => {
                    if let Some(o) = overlays.get(&id) {
                        o.place(frame);
                    }
                }
                Op::Gone(id) => {
                    overlays.remove(&id);
                }
                Op::Look(look) => with_icon(|i| i.set(look)),
                Op::Rows(rows) => with_icon(|i| i.set_menu(rows)),
                Op::Tip(tip) => with_icon(|i| i.set_tip(&tip)),
            }
        }
    })
    .detach();
}

fn with_icon(f: impl FnOnce(&StatusItem)) {
    ICON.with_borrow(|i| {
        if let Some(i) = i {
            f(i);
        }
    });
}

/// Puts the icon there; what's done with it goes to `event`, outside an update.
pub fn show_icon(event: impl Fn(lightair_platform::status_item::Event) + 'static) {
    let icon = StatusItem::new(event);
    if icon.is_none() {
        tracing::warn!("quick record: the system won't have an icon");
    }
    ICON.set(icon);
}

/// Takes the icon away (Windows shows a dead one until the pointer touches it otherwise).
pub fn drop_icon() {
    ICON.set(None);
}

pub fn set_look(look: Look) {
    post(Op::Look(look));
}

pub fn set_rows(rows: Vec<Row>) {
    post(Op::Rows(rows));
}

pub fn set_tip(tip: String) {
    post(Op::Tip(tip));
}

/// Whether someone can read a time in the icon now.
pub fn icon_shows_time() -> bool {
    ICON.with_borrow(|i| i.as_ref().is_some_and(StatusItem::shows_time))
}

/// Where the icon is, when it's to be seen.
pub fn icon_place() -> Option<Frame> {
    ICON.with_borrow(|i| i.as_ref().and_then(StatusItem::place))
}

/// Whether a window is one of the pieces' (they don't count as Lightair being on screen).
pub fn is_piece(window: WindowId) -> bool {
    SURFACES.with_borrow(|s| s.open.values().any(|o| o.window.window_id() == window))
}

/// A piece's view.
pub fn view(piece: Piece, quick: &Entity<Quick>, cx: &mut App) -> AnyView {
    let q = quick.clone();
    match piece {
        Piece::Shade(n) => cx.new(|cx| super::shade::Shade::new(q, n, cx)).into(),
        Piece::Bubble => cx.new(|cx| super::bubble::Bubble::new(q, cx)).into(),
        Piece::Tools => cx.new(|cx| super::bubble::Tools::new(q, cx)).into(),
        Piece::Count => cx.new(|cx| super::cards::Count::new(q, cx)).into(),
        Piece::Bar => cx.new(|cx| super::bar::Bar::new(q, cx)).into(),
        Piece::Level => cx.new(|cx| super::bar::Level::new(q, cx)).into(),
        Piece::Ask => cx.new(|cx| super::cards::AskCard::new(q, cx)).into(),
        Piece::Pill => cx.new(|cx| super::pill::Pill::new(q, cx)).into(),
        Piece::Cards => cx.new(|cx| super::card::Cards::new(q, cx)).into(),
        Piece::Notice => cx.new(|cx| super::cards::NoticeCard::new(q, cx)).into(),
        Piece::Menu => cx.new(|cx| super::menu::MenuView::new(q, cx)).into(),
    }
}

/// Draws `view` again whenever `piece` changes.
pub fn follow<V: 'static>(quick: &Entity<Quick>, piece: Piece, cx: &mut Context<V>) {
    cx.subscribe(quick, move |_, _, changed: &Redraw, cx| {
        if changed.0 & piece.bit() != 0 {
            cx.notify();
        }
    })
    .detach();
}

/// A piece in its window, with the keys it's sent.
struct Root {
    quick: Entity<Quick>,
    piece: Piece,
    view: AnyView,
    focus: FocusHandle,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                this.quick.update(cx, |q, cx| q.key(&e.keystroke, cx));
            }))
            .child(self.view.clone())
    }
}

/// Makes what's on screen what [`Quick::wanted`] says. Outside any update of it.
pub fn sync(quick: &Entity<Quick>, cx: &mut App) {
    let wanted = quick.read(cx).wanted();
    #[cfg(feature = "test-hooks")]
    if super::check::stage(&wanted, quick, cx) {
        return;
    }
    // (a test copy never draws over the person's screen)
    if !super::may_use_screen() {
        return;
    }
    let gone: Vec<(Piece, AnyWindowHandle)> = SURFACES.with_borrow(|s| {
        s.open.iter().filter(|(p, _)| !wanted.iter().any(|w| w.piece == **p)).map(|(p, o)| (*p, o.window)).collect()
    });
    for (piece, window) in gone {
        SURFACES.with_borrow_mut(|s| s.open.remove(&piece));
        post(Op::Gone(window.window_id()));
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
    for w in wanted {
        let known = SURFACES.with_borrow(|s| s.open.get(&w.piece).map(|o| (o.window, o.placed)));
        match known {
            Some((_, placed)) if placed == w => {}
            Some((window, _)) => {
                SURFACES.with_borrow_mut(|s| {
                    if let Some(o) = s.open.get_mut(&w.piece) {
                        o.placed = w;
                    }
                });
                post(Op::Place(window.window_id(), w.frame));
            }
            None => {
                if let Some(window) = open(w, quick, cx) {
                    SURFACES.with_borrow_mut(|s| s.open.insert(w.piece, Open { window, placed: w }));
                }
            }
        }
    }
}

/// A piece's window as [`sync`] makes them, first drawn but never shown: for a check's timing.
#[cfg(feature = "test-hooks")]
pub fn open_unseen(w: Placed, quick: &Entity<Quick>, cx: &mut App) -> Option<AnyWindowHandle> {
    make(w, quick, cx)
}

/// The same, then made an overlay, placed and shown as they are for real, but where nobody can see
/// it: far off every display, clear, and with every click going through it. Never with the keyboard.
#[cfg(all(feature = "test-hooks", target_os = "macos"))]
pub fn open_far(mut w: Placed, quick: &Entity<Quick>, cx: &mut App) -> Option<AnyWindowHandle> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let window = make(w, quick, cx)?;
    let clear = window.update(cx, |_, window, _| unsafe {
        let Ok(RawWindowHandle::AppKit(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) else {
            return false;
        };
        let ns: *mut AnyObject = msg_send![h.ns_view.as_ptr() as *mut AnyObject, window];
        if ns.is_null() {
            return false;
        }
        let _: () = msg_send![ns, setAlphaValue: 0.0f64];
        true
    });
    if !clear.unwrap_or(false) {
        let _ = window.update(cx, |_, window, _| window.remove_window());
        return None;
    }
    w.frame.x -= 30_000.0;
    w.keys = false;
    adopt(window, w, true, cx);
    Some(window)
}

/// Makes a piece's window, not shown yet.
fn make(w: Placed, quick: &Entity<Quick>, cx: &mut App) -> Option<AnyWindowHandle> {
    let at = |v: f64| px((v / w.unit) as f32);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(at(w.frame.x), at(w.frame.y)),
            size: size(at(w.frame.w), at(w.frame.h)),
        })),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        // (it's never the active window, and what moves in it should move smoothly)
        inactive_frame_interval: None,
        ..Default::default()
    };
    let view = view(w.piece, quick, cx);
    let (q, piece) = (quick.clone(), w.piece);
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            if piece == Piece::Menu {
                // the small time's menu goes when something else gets the keyboard
                cx.observe_window_activation(window, |this: &mut Root, window, cx| {
                    if !window.is_window_active() && this.piece == Piece::Menu {
                        this.quick.update(cx, |q, cx| q.menu_left(cx));
                    }
                })
                .detach();
            }
            Root { quick: q, piece, view, focus }
        })
    });
    match opened {
        Ok(w) => Some(w.into()),
        Err(e) => {
            tracing::warn!(%e, "quick record: a window couldn't be made");
            None
        }
    }
}

/// Makes a piece's window and has it shown.
fn open(w: Placed, quick: &Entity<Quick>, cx: &mut App) -> Option<AnyWindowHandle> {
    let window = make(w, quick, cx)?;
    adopt(window, w, false, cx);
    Some(window)
}

/// Has a piece's window shown as an overlay (`through`: everything goes through it).
fn adopt(window: AnyWindowHandle, w: Placed, through: bool, cx: &mut App) {
    let handle = window.update(cx, |_, window, _| handle_of(window)).ok().flatten();
    let Some(handle) = handle else { return };
    let options = Options {
        order: w.piece.order(),
        click_through: through || w.piece == Piece::Level || w.piece == Piece::Count,
        keys: matches!(w.piece, Piece::Bar | Piece::Count) || w.keys,
        ..Options::default()
    };
    post(Op::Adopt { id: window.window_id(), handle, options, frame: w.frame, keys: w.keys });
}

/// A window as the platform's own calls take it.
pub fn handle_of(window: &Window) -> Option<Handle> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let raw = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => h.ns_view.as_ptr(),
        RawWindowHandle::Win32(h) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => return None,
    };
    // SAFETY: the handle was just asked of a window that's open
    unsafe { Handle::new(raw) }
}
