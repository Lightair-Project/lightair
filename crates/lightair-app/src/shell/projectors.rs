//! Projectors: a picture of one thing (the program, Studio mode's preview, a canvas, a scene, a
//! source, or the multiview) full screen on a monitor or in a window of its own, several at
//! once. Opened from the right-click menus (a scene, a layer, the stage, the canvas's tab),
//! View › Projector and View › Multiview, the title bar's projector button and the API.
//!
//! A projector's window draws nothing itself: its picture is a native layer under the window
//! (`native_preview`, a Metal layer on macOS) that a preview of the compositor's presents into,
//! frame by frame, on the compositor's own threads. The window's UI draws only when it opens,
//! resizes or what it shows changes. A canvas's or the program's projector is one more preview
//! of the canvas's frames (no extra drawing); a scene's or a source's is a view the compositor
//! draws at the window's size; the multiview is `lightair_preview::multiview`.
//!
//! Open projectors and the multiview's settings are kept in `projectors.json` (beside the
//! preferences) and opened again at launch: a full-screen one on its monitor if it's there,
//! else in a window. Test copies (`LIGHTAIR_OPEN`, `LIGHTAIR_PROJECT`) neither keep nor reopen
//! them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::*;
use lightair_model::{Id, Workspace};
use lightair_preview::Preview;
use lightair_preview::multiview::{self, Grid, Multiview, Shows, Spec, Tally, Tile};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::{self, tok};

// ------------------------------------------------------------------------------- the model

/// What a projector shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub(super) enum What {
    /// The primary canvas as it goes out.
    Program,
    /// Studio mode's cued scene (the program while Studio mode is off).
    Preview,
    /// A canvas as it goes out.
    Canvas(Id),
    /// A scene, on air or not.
    Scene(Id),
    /// A source alone.
    Source(Id),
    Multiview,
}

/// Where a projector is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    /// Full screen on the monitor with this id (its UUID); `None`: in a window.
    #[serde(default)]
    display: Option<String>,
    /// A window's frame (x, y, width, height in points).
    #[serde(default)]
    bounds: Option<[f32; 4]>,
    #[serde(default)]
    on_top: bool,
}

/// What the multiview's small tiles show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TileSet {
    /// The scenes in their order.
    #[default]
    Scenes,
    /// The sources the scenes show.
    Sources,
    /// Each tile chosen.
    Custom,
}

/// A tile chosen by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
enum Pick {
    Scene(Id),
    Source(Id),
    Empty,
}

/// The multiview's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Settings {
    grid: String,
    shows: TileSet,
    tally: bool,
    names: bool,
    meters: bool,
    clock: bool,
    /// The small tiles' choices, in order (Custom).
    custom: Vec<Pick>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            grid: Grid::default().key().into(),
            shows: TileSet::Scenes,
            tally: true,
            names: true,
            meters: true,
            clock: true,
            custom: Vec::new(),
        }
    }
}

impl Settings {
    fn grid(&self) -> Grid {
        Grid::from_key(&self.grid).unwrap_or_default()
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    open: Vec<(What, Place)>,
    multiview: Settings,
}

/// An open projector.
struct Open {
    id: u32,
    what: What,
    place: Place,
    window: AnyWindowHandle,
    view: WeakEntity<ProjectorView>,
}

/// Every open projector, and the multiview's settings (one set for the app).
#[derive(Default)]
pub(super) struct Projectors {
    open: Vec<Open>,
    settings: Settings,
    next: u32,
    /// Opened again from the file (once, at launch).
    restored: bool,
    /// The settings window, while it's open.
    settings_window: Option<AnyWindowHandle>,
    /// A write of the file is waiting.
    saving: bool,
}

impl Global for Projectors {}

fn path() -> PathBuf {
    crate::prefs::path().with_file_name("projectors.json")
}

/// A test copy: projectors aren't kept or opened again.
fn test_copy() -> bool {
    super::hooked() || std::env::var_os("LIGHTAIR_PROJECT").is_some()
}

/// Saves the open projectors and the settings, half a second after the last change.
fn save_soon(cx: &mut App) {
    if test_copy() || cx.default_global::<Projectors>().saving {
        return;
    }
    cx.default_global::<Projectors>().saving = true;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
        cx.update(|cx| {
            let p = cx.default_global::<Projectors>();
            p.saving = false;
            let saved = Saved {
                open: p.open.iter().map(|o| (o.what, o.place.clone())).collect(),
                multiview: p.settings.clone(),
            };
            if let Ok(text) = serde_json::to_string_pretty(&saved) {
                let _ = std::fs::write(path(), text);
            }
        });
    })
    .detach();
}

// ------------------------------------------------------------------------------- displays

/// A monitor as the menus list it.
#[derive(Clone)]
pub(super) struct Monitor {
    pub id: DisplayId,
    pub uuid: String,
    /// "Display 2 · LG UltraFine  3840×2160"
    pub label: String,
}

/// The monitors, the main one first, each named as the system names it.
pub(super) fn monitors(cx: &App) -> Vec<Monitor> {
    let mut displays = cx.displays();
    if let Some(primary) = cx.primary_display() {
        displays.sort_by_key(|d| d.id() != primary.id());
    }
    let named = lightair_capture::screen::displays();
    displays
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let b = d.bounds();
            let origin = (f32::from(b.origin.x) as f64, f32::from(b.origin.y) as f64);
            let found = named.iter().find(|n| n.id as u64 == u64::from(d.id())).or_else(|| {
                named.iter().find(|n| (n.origin.0 - origin.0).abs() < 1.0 && (n.origin.1 - origin.1).abs() < 1.0)
            });
            let (name, size) = match found {
                Some(n) => (Some(n.name.clone()), n.pixel_size),
                None => (None, (f32::from(b.size.width) as u32, f32::from(b.size.height) as u32)),
            };
            let label = match name {
                Some(name) => format!("Display {} · {name}  {}×{}", i + 1, size.0, size.1),
                None => format!("Display {}  {}×{}", i + 1, size.0, size.1),
            };
            Monitor { id: d.id(), uuid: d.uuid().map(|u| u.to_string()).unwrap_or_default(), label }
        })
        .collect()
}

/// "Display 2" for a monitor's id, as the list numbers it.
fn monitor_name(uuid: &str, cx: &App) -> String {
    monitors(cx)
        .iter()
        .find(|m| m.uuid == uuid)
        .map(|m| m.label.split("  ").next().unwrap_or(&m.label).split(" · ").next().unwrap_or("Display").to_string())
        .unwrap_or_else(|| "A display".into())
}

// ------------------------------------------------------------------------------- the menus

/// The View menu's projector actions: what, and on which monitor (`None`: in a window).
#[derive(Clone, PartialEq, gpui_kit::Action)]
#[action(namespace = lightair_projector, no_json)]
pub(super) struct OpenProjector {
    pub what: What,
    pub display: Option<u64>,
}

gpui_kit::actions!(lightair_projector, [MultiviewSettings, CloseAllProjectors]);

/// The menu bar's View items: Projector › each picture › each monitor, Multiview › each monitor
/// and Settings…, and Close All Projectors while some are open. Read from what the main window
/// last saw (`remember_menus`): the menu bar is made without a window.
pub(super) fn view_items() -> Vec<MenuItem> {
    MENUS.with(|m| {
        let m = m.borrow();
        let places = |what: What| -> Vec<MenuItem> {
            m.monitors
                .iter()
                .map(|(id, label)| MenuItem::action(label.clone(), OpenProjector { what, display: Some(*id) }))
                .chain([MenuItem::action("In a Window", OpenProjector { what, display: None })])
                .collect()
        };
        let mut pictures = vec![
            MenuItem::submenu(Menu::new("Program").items(places(What::Program))),
            MenuItem::submenu(Menu::new("Preview").items(places(What::Preview))),
        ];
        for (id, name) in &m.canvases {
            pictures.push(MenuItem::submenu(Menu::new(format!("Canvas · {name}")).items(places(What::Canvas(*id)))));
        }
        let mut multi = places(What::Multiview);
        multi.extend([MenuItem::separator(), MenuItem::action("Settings…", MultiviewSettings)]);
        let mut items = vec![
            MenuItem::submenu(Menu::new("Projector").items(pictures)),
            MenuItem::submenu(Menu::new("Multiview").items(multi)),
        ];
        if m.open > 0 {
            items.push(MenuItem::action("Close All Projectors", CloseAllProjectors));
        }
        items
    })
}

/// What the menu bar's projector items list.
#[derive(Default, PartialEq)]
struct MenuInfo {
    monitors: Vec<(u64, String)>,
    canvases: Vec<(Id, String)>,
    open: usize,
}

thread_local! {
    static MENUS: RefCell<MenuInfo> = RefCell::default();
    /// When the monitors were last looked at.
    static LOOKED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// The app-wide handlers of the projector actions.
pub(super) fn bind(cx: &mut App) {
    cx.on_action(|a: &OpenProjector, cx| {
        let (what, display) = (a.what, a.display.map(DisplayId::from));
        open(what, display, cx);
    });
    cx.on_action(|_: &MultiviewSettings, cx| open_settings(cx));
    cx.on_action(|_: &CloseAllProjectors, cx| close_all(cx));
}

/// "Open projector ›" with each monitor, then "In a window", for `what`.
pub(super) fn open_item(menu: PopupMenu, what: What, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    let monitors = monitors(cx);
    menu.submenu_with_icon(Some(ui::icon("projector")), "Open projector", window, cx, move |mut m, _, _| {
        for mon in &monitors {
            let id = mon.id;
            m = m.item(PopupMenuItem::new(mon.label.clone()).icon(ui::icon("monitor")).on_click(move |_, _, cx| {
                open(what, Some(id), cx);
            }));
        }
        m.separator().item(PopupMenuItem::new("In a window").icon(ui::icon("app-window")).on_click(move |_, _, cx| {
            open(what, None, cx);
        }))
    })
}

/// The canvas tab's menu: a projector of the canvas on each monitor, or in a window (the tab's
/// menu has no submenus).
pub(super) fn tab_items(menu: PopupMenu, canvas: Id, cx: &App) -> PopupMenu {
    let mut menu = menu.separator();
    for mon in monitors(cx) {
        let id = mon.id;
        let name = mon.label.split("  ").next().unwrap_or(&mon.label).to_string();
        menu = menu.item(PopupMenuItem::new(format!("Projector on {name}")).on_click(move |_, _, cx| {
            open(What::Canvas(canvas), Some(id), cx);
        }));
    }
    menu.item(PopupMenuItem::new("Projector in a window").on_click(move |_, _, cx| {
        open(What::Canvas(canvas), None, cx);
    }))
}

// ------------------------------------------------------------------------------- opening

/// Opens a projector of `what`: full screen on `display`, or in a window beside the main one.
pub(super) fn open(what: What, display: Option<DisplayId>, cx: &mut App) -> Option<u32> {
    let uuid = display
        .and_then(|d| cx.displays().into_iter().find(|x| x.id() == d))
        .and_then(|d| d.uuid().ok())
        .map(|u| u.to_string());
    open_at(what, Place { display: uuid, bounds: None, on_top: false }, cx)
}

/// The projector of `what` full screen on `display`, if one is open there.
pub(super) fn full_on(what: What, display: Option<DisplayId>, cx: &mut App) -> Option<u32> {
    let uuid = display
        .and_then(|d| cx.displays().into_iter().find(|x| x.id() == d))
        .and_then(|d| d.uuid().ok())
        .map(|u| u.to_string())?;
    cx.default_global::<Projectors>()
        .open
        .iter()
        .find(|o| o.what == what && o.place.display.as_deref() == Some(uuid.as_str()))
        .map(|o| o.id)
}

/// Opens a projector of `what` at `place` once the current update is over (it may be asked from
/// inside the main window's); its id.
fn open_at(what: What, place: Place, cx: &mut App) -> Option<u32> {
    let p = cx.default_global::<Projectors>();
    p.next += 1;
    let id = p.next;
    cx.defer(move |cx| open_now(id, what, place, cx));
    Some(id)
}

fn open_now(id: u32, what: What, mut place: Place, cx: &mut App) {
    let Some(shell) = super::dock_windows::shell(cx) else { return };
    let display = place
        .display
        .as_ref()
        .and_then(|u| cx.displays().into_iter().find(|d| d.uuid().is_ok_and(|x| x.to_string() == *u)));
    // its monitor unplugged: a window on the main display
    if display.is_none() {
        place.display = None;
    }
    let full = display.is_some();
    let title = shell.read(cx).projector_title(what, cx);
    let bounds = match (&display, place.bounds) {
        (Some(d), _) => d.bounds(),
        (None, Some([x, y, w, h])) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        (None, None) => {
            let main = cx
                .primary_display()
                .map(|d| d.visible_bounds())
                .unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
            let n = cx.default_global::<Projectors>().open.len() as f32;
            let s = size(px(960.), px(540.));
            Bounds::new(point(main.right() - s.width - px(60.) - px(n * 24.), main.top() + px(80.) + px(n * 24.)), s)
        }
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: (!full)
            .then(|| TitlebarOptions { title: Some(format!("Projector · {title}").into()), ..Default::default() }),
        display_id: display.as_ref().map(|d| d.id()),
        window_background: WindowBackgroundAppearance::Transparent,
        window_min_size: Some(size(px(240.), px(160.))),
        focus: full && !super::hooked(),
        ..Default::default()
    };
    let weak = shell.downgrade();
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        window.on_window_should_close(cx, move |_, cx| {
            forget(id, cx);
            true
        });
        if full {
            // the whole monitor, its menu bar and Dock too (macOS: no Space of its own)
            if cfg!(target_os = "macos") {
                window.toggle_simple_fullscreen();
            } else {
                window.toggle_fullscreen();
            }
        }
        cx.new(|cx| ProjectorView::new(id, what, full, weak, window, cx))
    });
    match opened {
        Ok((handle, view)) => {
            if place.on_top {
                set_on_top(handle, true, cx);
            }
            if full {
                crate::native_preview::hide_cursor();
            }
            cx.default_global::<Projectors>().open.push(Open {
                id,
                what,
                place,
                window: handle,
                view: view.downgrade(),
            });
            changed(cx);
        }
        Err(e) => tracing::warn!(%e, "projector window"),
    }
}

/// The open projectors changed: kept, and the menus and title bar told.
fn changed(cx: &mut App) {
    save_soon(cx);
    // (after the update that changed them: it may be the main window's)
    cx.defer(|cx| {
        if let Some(shell) = super::dock_windows::shell(cx) {
            let full = cx.default_global::<Projectors>().open.iter().any(|o| o.place.display.is_some());
            shell.update(cx, |s, cx| {
                // the floating panels put away for a full-screen canvas (⇧⌘F) come back with it
                if !full && s.floating_stash.is_some() {
                    s.unstash_floating(cx);
                }
                s.remember_menus(true, cx);
                cx.notify();
            });
        }
    });
}

/// A projector's window closed (or is closing): no longer open.
fn forget(id: u32, cx: &mut App) {
    let p = cx.default_global::<Projectors>();
    let before = p.open.len();
    p.open.retain(|o| o.id != id);
    if p.open.len() != before {
        changed(cx);
    }
}

/// Closes the projector `id`.
pub(super) fn close(id: u32, cx: &mut App) {
    let Some(handle) = cx.default_global::<Projectors>().open.iter().find(|o| o.id == id).map(|o| o.window) else {
        return;
    };
    forget(id, cx);
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, w, _| {
            if w.is_simple_fullscreen() {
                w.toggle_simple_fullscreen();
            }
            w.remove_window();
        });
    });
}

pub(super) fn close_all(cx: &mut App) {
    let ids: Vec<u32> = cx.default_global::<Projectors>().open.iter().map(|o| o.id).collect();
    for id in ids {
        close(id, cx);
    }
}

/// Moves projector `id` to `display` (full screen) or a window: opened there, then this one closed.
fn move_to(id: u32, display: Option<DisplayId>, cx: &mut App) {
    let Some(what) = cx.default_global::<Projectors>().open.iter().find(|o| o.id == id).map(|o| o.what) else { return };
    close(id, cx);
    open(what, display, cx);
}

/// Keeps a projector's window over other windows, or not.
fn set_on_top(handle: AnyWindowHandle, on: bool, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(h) = HasWindowHandle::window_handle(window) else { return };
        match h.as_raw() {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(h) => {
                #[link(name = "objc")]
                unsafe extern "C" {
                    fn sel_registerName(name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
                    fn objc_msgSend();
                }
                // SAFETY: the view is the window's, alive while the window is
                unsafe {
                    let send: unsafe extern "C" fn(
                        *mut std::ffi::c_void,
                        *mut std::ffi::c_void,
                    ) -> *mut std::ffi::c_void = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
                    let set: unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, isize) =
                        std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
                    let ns_window = send(h.ns_view.as_ptr(), sel_registerName(c"window".as_ptr()));
                    if !ns_window.is_null() {
                        // NSFloatingWindowLevel, or NSNormalWindowLevel
                        set(ns_window, sel_registerName(c"setLevel:".as_ptr()), if on { 3 } else { 0 });
                    }
                }
            }
            #[cfg(windows)]
            RawWindowHandle::Win32(h) => {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
                };
                // SAFETY: the window's own handle
                unsafe {
                    SetWindowPos(
                        h.hwnd.get() as _,
                        if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE,
                    )
                };
            }
            _ => {}
        }
    });
}

fn toggle_on_top(id: u32, cx: &mut App) {
    let p = cx.default_global::<Projectors>();
    let Some(o) = p.open.iter_mut().find(|o| o.id == id) else { return };
    o.place.on_top = !o.place.on_top;
    let (handle, on) = (o.window, o.place.on_top);
    set_on_top(handle, on, cx);
    save_soon(cx);
}

/// Opens the projectors that were open when Lightair last quit (once).
fn restore(cx: &mut App) {
    if std::mem::replace(&mut cx.default_global::<Projectors>().restored, true) {
        return;
    }
    let saved: Saved = std::fs::read(path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    cx.default_global::<Projectors>().settings = saved.multiview;
    if test_copy() {
        return;
    }
    for (what, place) in saved.open {
        open_at(what, place, cx);
    }
}

// ------------------------------------------------------------------------------- the window

/// What a projector's layer shows.
enum Picture {
    None,
    One(Preview),
    Many(Rc<Multiview>),
}

/// A projector's window: only its picture, fitted, on black.
pub(super) struct ProjectorView {
    id: u32,
    what: What,
    full: bool,
    shell: WeakEntity<StudioWindow>,
    native: crate::native_preview::Shared,
    /// The layer's key in `native`.
    key: Id,
    picture: Picture,
    /// What the picture shows now: the scene and canvas a preview shows, or the canvas.
    showing: Option<(Id, Id)>,
    /// The picture's shape (the canvas's size).
    shape: (u32, u32),
    focus: FocusHandle,
    focused: bool,
    /// Where the pointer was last pressed with the right button (window points).
    pressed: Rc<Cell<Point<Pixels>>>,
    _observe: Vec<Subscription>,
}

impl ProjectorView {
    fn new(
        id: u32,
        what: What,
        full: bool,
        shell: WeakEntity<StudioWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // what it shows follows the workspace and Studio mode
        let mut observe: Vec<Subscription> =
            shell.upgrade().map(|s| cx.observe(&s, |this: &mut Self, _, cx| this.follow(cx))).into_iter().collect();
        // a window's frame is remembered as it's moved or resized
        observe.push(cx.observe_window_bounds(window, move |_, window, cx| {
            cx.notify();
            if !full {
                let b = window.bounds();
                let frame =
                    [f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)];
                if let Some(o) = cx.default_global::<Projectors>().open.iter_mut().find(|o| o.id == id) {
                    o.place.bounds = Some(frame);
                }
                save_soon(cx);
            }
        }));
        ProjectorView {
            id,
            what,
            full,
            shell,
            native: Default::default(),
            key: Id::new(),
            picture: Picture::None,
            showing: None,
            shape: (1920, 1080),
            focus: cx.focus_handle(),
            focused: false,
            pressed: Rc::new(Cell::new(Point::default())),
            _observe: observe,
        }
    }

    /// Shows what it should now (the shell changed): the picture made or changed, the multiview
    /// told; closed when what it showed is gone. Redrawn only when its shape changes.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.upgrade() else { return };
        let settings = cx.default_global::<Projectors>().settings.clone();
        let s = shell.read(cx);
        let ws = s.studio.read(cx).workspace().clone();
        let primary = ws.primary_canvas().clone();
        let (canvas, scene) = match self.what {
            What::Program => (primary.id, None),
            What::Canvas(c) => match ws.canvas(c) {
                Some(c) => (c.id, None),
                None => return self.gone(cx),
            },
            What::Preview => {
                let studio = s.studio.read(cx);
                let cued = studio.selected_scene.filter(|_| s.cue_scenes).or(ws.program);
                (primary.id, cued)
            }
            What::Scene(id) if ws.scene(id).is_some() => (primary.id, Some(id)),
            What::Source(id) if ws.sources.contains_key(&id) => (primary.id, Some(id)),
            What::Scene(_) | What::Source(_) => return self.gone(cx),
            What::Multiview => {
                let spec = s.multiview_spec(&settings, cx);
                let shape = spec.canvas_size;
                if let Picture::Many(m) = &self.picture {
                    m.set(spec);
                } else if let Some(m) = Multiview::start(spec, (1920, 1080)) {
                    self.picture = Picture::Many(Rc::new(m));
                    self.layer_changed();
                }
                if self.shape != shape {
                    self.shape = shape;
                    cx.notify();
                }
                return;
            }
        };
        let shape = ws.canvas(canvas).map_or((primary.width, primary.height), |c| (c.width, c.height));
        let want = (scene.unwrap_or(canvas), canvas);
        if self.showing != Some(want) || matches!(self.picture, Picture::None) {
            let same_kind =
                matches!(&self.picture, Picture::One(p) if p.source().is_some() == scene.is_some()) && scene.is_some();
            if same_kind {
                if let Picture::One(p) = &self.picture {
                    p.set_source(scene.map(|id| (id, canvas)));
                }
            } else {
                let p = Preview::attach_canvas(canvas);
                match scene {
                    Some(id) => p.set_source(Some((id, canvas))),
                    None => {
                        p.compose_program();
                    }
                }
                self.picture = Picture::One(p);
                self.layer_changed();
            }
            self.showing = Some(want);
            cx.notify();
        }
        if self.shape != shape {
            self.shape = shape;
            cx.notify();
        }
    }

    /// What it showed is gone (a scene or source removed): it closes.
    fn gone(&mut self, cx: &mut Context<Self>) {
        let id = self.id;
        cx.defer(move |cx| close(id, cx));
    }

    /// The picture is new: its preview presents into this window's layer (once there is one).
    fn layer_changed(&mut self) {
        let mut n = self.native.borrow_mut();
        let Some(n) = n.as_mut() else { return };
        // a Metal layer: each frame straight to the display (macOS)
        #[cfg(target_os = "macos")]
        let layer = n.direct_picture(self.key);
        #[cfg(not(target_os = "macos"))]
        let layer = n.picture(self.key);
        match &self.picture {
            Picture::One(p) => p.set_layer(Some(layer)),
            Picture::Many(m) => m.preview().set_layer(Some(layer)),
            Picture::None => {}
        }
    }

    fn menuing(&self) -> Menuing {
        Menuing {
            id: self.id,
            what: self.what,
            full: self.full,
            shell: self.shell.clone(),
            pressed: self.pressed.get(),
        }
    }
}

/// What a projector's right-click menu needs to know of it.
struct Menuing {
    id: u32,
    what: What,
    full: bool,
    shell: WeakEntity<StudioWindow>,
    pressed: Point<Pixels>,
}

/// A projector's right-click menu: (the multiview: what the tile under the pointer shows, its
/// settings), full screen on each monitor, a window, always on top, close.
#[allow(clippy::too_many_arguments)]
fn projector_menu(
    id: u32,
    what: What,
    full: bool,
    shell: WeakEntity<StudioWindow>,
    at: Point<Pixels>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let on_top = cx.default_global::<Projectors>().open.iter().find(|o| o.id == id).is_some_and(|o| o.place.on_top);
    let mut menu = menu;
    // the multiview: what the tile under the pointer shows
    if what == What::Multiview
        && let Some(shell) = shell.upgrade()
    {
        let settings = cx.default_global::<Projectors>().settings.clone();
        let bounds = window.bounds();
        let spec = shell.read(cx).multiview_spec(&settings, cx);
        let tile = multiview::tile_at(
            spec.grid,
            spec.options.clock,
            spec.canvas_size,
            (f32::from(bounds.size.width), f32::from(bounds.size.height)),
            (f32::from(at.x), f32::from(at.y)),
        );
        let large = spec.grid.large();
        if let Some(i) = tile.filter(|i| *i >= large) {
            let small = i - large;
            let ws = shell.read(cx).studio.read(cx).workspace().clone();
            let scenes: Vec<(Id, String)> = ws.scenes.iter().map(|s| (s.id, s.name.clone())).collect();
            let sources: Vec<(Id, String)> = picture_sources(&ws).into_iter().collect();
            let current = spec.tiles.get(i).map(|t| t.shows);
            menu = menu.submenu(format!("Tile {} shows", i + 1), window, cx, move |mut m, _, _| {
                let pick = |p: Pick| move |_: &ClickEvent, _: &mut Window, cx: &mut App| choose_tile(small, p, cx);
                for (id, name) in &scenes {
                    m = m.item(
                        PopupMenuItem::new(format!("Scene · {name}"))
                            .checked(current == Some(Shows::Scene(*id)))
                            .on_click(pick(Pick::Scene(*id))),
                    );
                }
                m = m.separator();
                for (id, name) in &sources {
                    m = m.item(
                        PopupMenuItem::new(name.clone())
                            .checked(current == Some(Shows::Source(*id)))
                            .on_click(pick(Pick::Source(*id))),
                    );
                }
                m.separator().item(PopupMenuItem::new("Empty").checked(current.is_none()).on_click(pick(Pick::Empty)))
            });
        }
        menu = menu
            .item(
                PopupMenuItem::new("Multiview settings…")
                    .icon(ui::icon("settings"))
                    .on_click(|_, _, cx| open_settings(cx)),
            )
            .separator();
    }
    for mon in monitors(cx) {
        let d = mon.id;
        let name = mon.label.split("  ").next().unwrap_or(&mon.label).to_string();
        menu = menu.item(
            PopupMenuItem::new(format!("Full screen on {name}")).on_click(move |_, _, cx| move_to(id, Some(d), cx)),
        );
    }
    menu.item(PopupMenuItem::new("Window").disabled(!full).on_click(move |_, _, cx| move_to(id, None, cx)))
        .item(
            PopupMenuItem::new("Always on top")
                .checked(on_top)
                .disabled(full)
                .on_click(move |_, _, cx| toggle_on_top(id, cx)),
        )
        .separator()
        .item(PopupMenuItem::new("Close").on_click(move |_, _, cx| close(id, cx)))
}

impl Render for ProjectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let made = {
            let mut n = self.native.borrow_mut();
            if n.is_none() {
                let black: Hsla = gpui_kit::rgb(0x000000).into();
                *n = crate::native_preview::NativePreview::attach(window, black, black);
                n.is_some()
            } else {
                false
            }
        };
        if made || matches!(self.picture, Picture::None) {
            self.follow(cx);
            if made {
                self.layer_changed();
            }
        }
        if self.full && !self.focused {
            self.focused = true;
            window.focus(&self.focus, cx);
        }
        let native = self.native.clone();
        let (key, shape) = (self.key, self.shape);
        let scale = window.scale_factor();
        let sized: Option<(Preview, bool)> = match &self.picture {
            Picture::One(p) => Some((p.clone(), p.source().is_some())),
            _ => None,
        };
        let many = match &self.picture {
            Picture::Many(m) => Some(m.clone()),
            _ => None,
        };
        let pressed = self.pressed.clone();
        let me = cx.entity().downgrade();
        div()
            .id("projector")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                // Esc, or ⇧⌘F (the canvas full screen's own key), leaves full screen
                let k = &ev.keystroke;
                let shift_cmd_f = k.key == "f" && k.modifiers.shift && (k.modifiers.platform || k.modifiers.control);
                if this.full && (k.key == "escape" || shift_cmd_f) {
                    close(this.id, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, move |ev, _, _| pressed.set(ev.position))
            .context_menu(move |menu, window, cx| match me.upgrade() {
                Some(v) => {
                    let Menuing { id, what, full, shell, pressed } = v.read(cx).menuing();
                    projector_menu(id, what, full, shell, pressed, menu, window, cx)
                }
                None => menu,
            })
            .child(
                canvas(
                    move |b, _, _| {
                        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
                        // the picture whole, its shape kept; the multiview fills the window
                        let (w, h) = if many.is_some() {
                            (bw, bh)
                        } else {
                            let s = (bw / shape.0.max(1) as f32).min(bh / shape.1.max(1) as f32);
                            (shape.0 as f32 * s, shape.1 as f32 * s)
                        };
                        let at = point(b.origin.x + px((bw - w) / 2.0), b.origin.y + px((bh - h) / 2.0));
                        if let Some(n) = native.borrow_mut().as_mut() {
                            n.place(Some(b), &[(key, Bounds::new(at, size(px(w), px(h))))]);
                            n.refit();
                        }
                        let pixels = ((w * scale).round() as u32, (h * scale).round() as u32);
                        // a scene or source drawn at the size it's shown at (at most the canvas's)
                        if let Some((p, view)) = &sized
                            && *view
                        {
                            p.set_size(Some(pixels));
                        }
                        if let Some(m) = &many {
                            m.set_size((pixels.0.min(3840), pixels.1.min(2160)));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }
}

// ------------------------------------------------------------------------------- the multiview

/// Sources with a picture the scenes show, in the order the scenes show them (named).
fn picture_sources(ws: &Workspace) -> Vec<(Id, String)> {
    let mut out: Vec<(Id, String)> = Vec::new();
    for scene in &ws.scenes {
        for o in scene.flatten().objects {
            let Some(id) = o.source else { continue };
            let Some(source) = ws.sources.get(&id) else { continue };
            if lightair_model::kinds::is_audio(&source.kind) || out.iter().any(|(s, _)| *s == id) {
                continue;
            }
            out.push((id, source.name.clone()));
        }
    }
    out
}

/// A tile chosen by hand: the multiview shows Custom tiles from now on, the others as they were.
fn choose_tile(small: usize, pick: Pick, cx: &mut App) {
    let Some(shell) = super::dock_windows::shell(cx) else { return };
    let settings = cx.default_global::<Projectors>().settings.clone();
    let mut custom = settings.custom.clone();
    if settings.shows != TileSet::Custom {
        // the tiles as they are now become the custom ones
        let spec = shell.read(cx).multiview_spec(&settings, cx);
        custom = spec
            .tiles
            .iter()
            .skip(spec.grid.large())
            .map(|t| match t.shows {
                Shows::Scene(id) => Pick::Scene(id),
                Shows::Source(id) => Pick::Source(id),
                _ => Pick::Empty,
            })
            .collect();
    }
    if custom.len() <= small {
        custom.resize(small + 1, Pick::Empty);
    }
    custom[small] = pick;
    update_settings(cx, |s| {
        s.shows = TileSet::Custom;
        s.custom = custom;
    });
}

/// Changes the multiview's settings: every multiview shows them, and they're kept.
fn update_settings(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    f(&mut cx.default_global::<Projectors>().settings);
    save_soon(cx);
    let views: Vec<WeakEntity<ProjectorView>> = cx
        .default_global::<Projectors>()
        .open
        .iter()
        .filter(|o| o.what == What::Multiview)
        .map(|o| o.view.clone())
        .collect();
    // (after this update: it may be the main window's, which they read)
    cx.defer(move |cx| {
        for v in views {
            let _ = v.update(cx, |v, cx| v.follow(cx));
        }
    });
    if let Some(w) = cx.default_global::<Projectors>().settings_window {
        let _ = w.update(cx, |_, _, cx| cx.refresh_windows());
    }
}

impl StudioWindow {
    /// What the multiview shows now, with `settings`.
    pub(super) fn multiview_spec(&self, settings: &Settings, cx: &App) -> Spec {
        let studio = self.studio.read(cx);
        let ws = studio.workspace().clone();
        let canvas = ws.primary_canvas().clone();
        let grid = settings.grid();
        let program = ws.program;
        let cued = studio.selected_scene.filter(|_| self.cue_scenes);
        let scene_sources = |id: Id| -> Vec<Id> { ws.tally(id) };
        let tracks_of = |sources: &[Id]| -> Vec<Id> {
            ws.tracks.iter().filter(|t| sources.contains(&t.source)).map(|t| t.id).collect()
        };
        let name_of = |id: Id| ws.scene(id).map_or_else(String::new, |s| s.name.clone());
        let on_program = program.map(&scene_sources).unwrap_or_default();
        let on_cue = cued.map(&scene_sources).unwrap_or_default();
        let scene_tile = |id: Id| -> Tile {
            let tally = if program == Some(id) {
                Tally::Program
            } else if cued == Some(id) {
                Tally::Preview
            } else {
                Tally::None
            };
            Tile {
                shows: Shows::Scene(id),
                name: name_of(id),
                number: ws.scene_index(id).map(|i| i as u32 + 1),
                tally,
                meters: tracks_of(&scene_sources(id)),
            }
        };
        let source_tile = |id: Id| -> Tile {
            let tally = if on_program.contains(&id) {
                Tally::Program
            } else if on_cue.contains(&id) {
                Tally::Preview
            } else {
                Tally::None
            };
            Tile {
                shows: Shows::Source(id),
                name: ws.sources.get(&id).map_or_else(String::new, |s| s.name.clone()),
                number: None,
                tally,
                meters: tracks_of(&[id]),
            }
        };
        let empty =
            || Tile { shows: Shows::Empty, name: String::new(), number: None, tally: Tally::None, meters: vec![] };
        let mut tiles: Vec<Tile> = Vec::new();
        // the large tiles: Preview then Program (one large tile: Program)
        let program_tile = Tile {
            shows: Shows::Program,
            name: format!("Program · {}", program.map(&name_of).unwrap_or_default()),
            number: None,
            tally: Tally::Program,
            meters: vec![lightair_model::MASTER_ID],
        };
        match grid.large() {
            2 => {
                let preview = studio.selected_scene.filter(|_| self.cue_scenes).or(program);
                tiles.push(match preview {
                    Some(id) => Tile {
                        name: format!("Preview · {}", name_of(id)),
                        number: None,
                        tally: if self.cue_scenes { Tally::Preview } else { Tally::None },
                        ..scene_tile(id)
                    },
                    None => empty(),
                });
                tiles.push(program_tile);
            }
            1 => tiles.push(program_tile),
            _ => {}
        }
        let room = grid.tiles() - grid.large();
        let small: Vec<Tile> = match settings.shows {
            TileSet::Scenes => ws.scenes.iter().take(room).map(|s| scene_tile(s.id)).collect(),
            TileSet::Sources => picture_sources(&ws).into_iter().take(room).map(|(id, _)| source_tile(id)).collect(),
            TileSet::Custom => settings
                .custom
                .iter()
                .take(room)
                .map(|p| match *p {
                    Pick::Scene(id) if ws.scene(id).is_some() => scene_tile(id),
                    Pick::Source(id) if ws.sources.contains_key(&id) => source_tile(id),
                    _ => empty(),
                })
                .collect(),
        };
        tiles.extend(small);
        let utc_offset_s = chrono::Local::now().offset().local_minus_utc();
        Spec {
            canvas: canvas.id,
            canvas_size: (canvas.width, canvas.height),
            grid,
            tiles,
            options: multiview::Options {
                tally: settings.tally,
                names: settings.names,
                meters: settings.meters,
                clock: settings.clock,
                utc_offset_s,
            },
        }
    }

    /// A projector's name: "Program", "Canvas · Vertical", "Scene · Intro", "Camera".
    fn projector_title(&self, what: What, cx: &App) -> String {
        let ws = self.studio.read(cx).workspace().clone();
        match what {
            What::Program => "Program".into(),
            What::Preview => "Preview".into(),
            What::Multiview => "Multiview".into(),
            What::Canvas(id) => format!("Canvas · {}", ws.canvas(id).map_or("", |c| c.name.as_str())),
            What::Scene(id) => format!("Scene · {}", ws.scene(id).map_or("", |s| s.name.as_str())),
            What::Source(id) => ws.sources.get(&id).map_or_else(|| "Source".into(), |s| s.name.clone()),
        }
    }

    /// Keeps the menu bar's projector items up to date (the monitors looked at every 2 s at
    /// most; `now`: at once).
    pub(super) fn remember_menus(&self, now: bool, cx: &mut App) {
        let due = now || LOOKED.with(|l| l.get().is_none_or(|t| t.elapsed().as_secs() >= 2));
        if !due {
            return;
        }
        LOOKED.with(|l| l.set(Some(std::time::Instant::now())));
        let ws = self.studio.read(cx).workspace().clone();
        let info = MenuInfo {
            monitors: monitors(cx).into_iter().map(|m| (u64::from(m.id), m.label)).collect(),
            canvases: ws.canvases.iter().map(|c| (c.id, c.name.clone())).collect(),
            open: cx.default_global::<Projectors>().open.len(),
        };
        let fresh = MENUS.with(|m| *m.borrow() != info);
        if fresh {
            MENUS.with(|m| *m.borrow_mut() = info);
            self.refresh_window_menu(cx);
        }
    }

    /// The title bar's projector button, while any projector is open: its count, and a menu of
    /// them (what, where; Move to…, Close), Open projector… and Close all. Also opens the
    /// projectors kept from the last time, the first time the title bar draws.
    pub(super) fn projectors_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !cx.default_global::<Projectors>().restored {
            cx.defer(restore);
        }
        self.remember_menus(false, cx);
        let listed: Vec<(u32, What, Place)> =
            cx.default_global::<Projectors>().open.iter().map(|o| (o.id, o.what, o.place.clone())).collect();
        if listed.is_empty() {
            return None;
        }
        let rows: Vec<(u32, String, Place)> =
            listed.into_iter().map(|(id, what, place)| (id, self.projector_title(what, cx), place)).collect();
        let count = rows.len();
        let wheres: Vec<String> = rows
            .iter()
            .map(|(_, _, place)| match &place.display {
                Some(u) => format!("{} · full screen", monitor_name(u, cx)),
                None => match place.bounds {
                    Some([_, _, w, h]) => format!("Window · {}×{}", w as u32, h as u32),
                    None => "Window".into(),
                },
            })
            .collect();
        Some(
            Button::new("projectors")
                .icon(ui::icon("projector"))
                .label(count.to_string())
                .small()
                .ghost()
                .tooltip("Projectors")
                .dropdown_menu(move |mut menu, window, cx| {
                    menu = menu.label(format!("Projectors · {count} open"));
                    for ((id, title, _), where_) in rows.iter().zip(&wheres) {
                        let id = *id;
                        let monitors = monitors(cx);
                        menu = menu.submenu(format!("{title}  —  {where_}"), window, cx, move |mut m, _, _| {
                            for mon in &monitors {
                                let d = mon.id;
                                let name = mon.label.split("  ").next().unwrap_or(&mon.label).to_string();
                                m = m.item(
                                    PopupMenuItem::new(format!("Move to {name}"))
                                        .on_click(move |_, _, cx| move_to(id, Some(d), cx)),
                                );
                            }
                            m.item(
                                PopupMenuItem::new("Move to a window").on_click(move |_, _, cx| move_to(id, None, cx)),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new("Close").icon(ui::icon("x")).on_click(move |_, _, cx| close(id, cx)),
                            )
                        });
                    }
                    let monitors = monitors(cx);
                    menu.separator()
                        .submenu("Open projector…", window, cx, move |mut m, _, _| {
                            for (what, label) in
                                [(What::Program, "Program"), (What::Preview, "Preview"), (What::Multiview, "Multiview")]
                            {
                                for mon in &monitors {
                                    let d = mon.id;
                                    let name = mon.label.split("  ").next().unwrap_or(&mon.label).to_string();
                                    m = m.item(PopupMenuItem::new(format!("{label} on {name}")).on_click(
                                        move |_, _, cx| {
                                            open(what, Some(d), cx);
                                        },
                                    ));
                                }
                                m = m.item(PopupMenuItem::new(format!("{label} in a window")).on_click(
                                    move |_, _, cx| {
                                        open(what, None, cx);
                                    },
                                ));
                            }
                            m
                        })
                        .item(PopupMenuItem::new("Close all").on_click(|_, _, cx| close_all(cx)))
                })
                .into_any_element(),
        )
    }

    /// The API: `projector.open {what, scene|source|canvas, display}`, `projector.close {id|all}`,
    /// `projector.list`, `multiview.get`, `multiview.set {layout, shows, tally, names, meters, clock}`.
    pub(super) fn projector_api(
        &mut self,
        call: &lightair_remote::Call,
        cx: &mut Context<Self>,
    ) -> Option<lightair_remote::Reply> {
        use lightair_remote::ApiError;
        let p = &call.params;
        let text = |k: &str| p.get(k).and_then(Value::as_str);
        Some(match call.method.as_str() {
            "projector.list" => Ok(self.projectors_json(cx)),
            "projector.open" => (|| {
                let ws = self.studio.read(cx).workspace().clone();
                let named = |k: &str| text(k).or(text("name"));
                let what = match text("what").unwrap_or("program") {
                    "program" => What::Program,
                    "preview" => What::Preview,
                    "multiview" => What::Multiview,
                    "canvas" => {
                        let key = named("canvas").ok_or_else(|| ApiError::invalid("canvas: which canvas"))?;
                        let c = super::remote::pick(ws.canvases.iter(), key, |c| c.id, |c| c.name.as_str())
                            .ok_or_else(|| ApiError::not_found(format!("no canvas {key}")))?;
                        What::Canvas(c.id)
                    }
                    "scene" => What::Scene(
                        super::remote::scene_by(
                            &ws,
                            named("scene").ok_or_else(|| ApiError::invalid("scene: which scene"))?,
                        )?
                        .id,
                    ),
                    "source" => {
                        let key = named("source").ok_or_else(|| ApiError::invalid("source: which source"))?;
                        What::Source(
                            super::remote::pick(ws.sources.values(), key, |s| s.id, |s| s.name.as_str())
                                .ok_or_else(|| ApiError::not_found(format!("no source {key}")))?
                                .id,
                        )
                    }
                    // a scene's or a source's name (OBS's source projector)
                    "named" => {
                        let key = named("source").ok_or_else(|| ApiError::invalid("name: which scene or source"))?;
                        match super::remote::scene_by(&ws, key) {
                            Ok(s) => What::Scene(s.id),
                            Err(_) => What::Source(
                                super::remote::pick(ws.sources.values(), key, |s| s.id, |s| s.name.as_str())
                                    .ok_or_else(|| ApiError::not_found(format!("no scene or source {key}")))?
                                    .id,
                            ),
                        }
                    }
                    other => {
                        return Err(ApiError::invalid(format!(
                            "what: program, preview, canvas, scene, source or multiview, not {other}"
                        )));
                    }
                };
                // displays counted from 1, as the menus list them; none: a window
                let display = match p.get("display").and_then(Value::as_u64) {
                    Some(n) => Some(
                        monitors(cx)
                            .get((n as usize).saturating_sub(1))
                            .map(|m| m.id)
                            .ok_or_else(|| ApiError::not_found(format!("no display {n}")))?,
                    ),
                    None => None,
                };
                let id =
                    open(what, display, cx).ok_or_else(|| ApiError::failed("the projector's window didn't open"))?;
                Ok(json!({"id": id}))
            })(),
            "projector.close" => {
                if p.get("all").and_then(Value::as_bool) == Some(true) {
                    close_all(cx);
                    Ok(json!({}))
                } else {
                    match p.get("id").and_then(Value::as_u64) {
                        Some(id) if cx.default_global::<Projectors>().open.iter().any(|o| o.id as u64 == id) => {
                            close(id as u32, cx);
                            Ok(json!({}))
                        }
                        Some(id) => Err(ApiError::not_found(format!("no projector {id}"))),
                        None => Err(ApiError::invalid("id, or all: true")),
                    }
                }
            }
            "multiview.get" => {
                Ok(serde_json::to_value(&cx.default_global::<Projectors>().settings).unwrap_or_default())
            }
            "multiview.set" => {
                if let Some(l) = text("layout")
                    && Grid::from_key(l).is_none()
                {
                    return Some(Err(ApiError::invalid("layout: 2x2, 3x3, 1+4, 1+8 or 2+8")));
                }
                let shows = match text("shows") {
                    Some("scenes") => Some(TileSet::Scenes),
                    Some("sources") => Some(TileSet::Sources),
                    Some("custom") => Some(TileSet::Custom),
                    Some(other) => {
                        return Some(Err(ApiError::invalid(format!("shows: scenes, sources or custom, not {other}"))));
                    }
                    None => None,
                };
                let flag = |k: &str| p.get(k).and_then(Value::as_bool);
                let (tally, names, meters, clock) = (flag("tally"), flag("names"), flag("meters"), flag("clock"));
                let layout = text("layout").and_then(Grid::from_key);
                update_settings(cx, |s| {
                    if let Some(g) = layout {
                        s.grid = g.key().into();
                    }
                    if let Some(v) = shows {
                        s.shows = v;
                    }
                    s.tally = tally.unwrap_or(s.tally);
                    s.names = names.unwrap_or(s.names);
                    s.meters = meters.unwrap_or(s.meters);
                    s.clock = clock.unwrap_or(s.clock);
                });
                Ok(serde_json::to_value(&cx.default_global::<Projectors>().settings).unwrap_or_default())
            }
            _ => return None,
        })
    }

    fn projectors_json(&self, cx: &mut Context<Self>) -> Value {
        let open: Vec<(u32, What, Place)> =
            cx.default_global::<Projectors>().open.iter().map(|o| (o.id, o.what, o.place.clone())).collect();
        let monitors = monitors(cx);
        let list: Vec<Value> = open
            .into_iter()
            .map(|(id, what, place)| {
                let display = place.display.as_ref().and_then(|u| monitors.iter().position(|m| m.uuid == *u)).map(|i| i + 1);
                json!({"id": id, "what": what, "title": self.projector_title(what, cx), "display": display, "on_top": place.on_top})
            })
            .collect();
        json!({
            "projectors": list,
            "displays": monitors.iter().enumerate().map(|(i, m)| json!({"display": i + 1, "name": m.label})).collect::<Vec<_>>(),
        })
    }
}

// ------------------------------------------------------------------------------- settings

/// View › Multiview › Settings…: a small window (one at a time).
fn open_settings(cx: &mut App) {
    if let Some(w) = cx.default_global::<Projectors>().settings_window
        && w.update(cx, |_, w, _| w.activate_window()).is_ok()
    {
        return;
    }
    let at = cx
        .primary_display()
        .map(|d| d.visible_bounds())
        .unwrap_or(Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))));
    let s = size(px(420.), px(380.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(at.center().x - s.width / 2.0, at.top() + px(120.)),
            s,
        ))),
        titlebar: Some(TitlebarOptions { title: Some("Multiview".into()), ..Default::default() }),
        is_resizable: false,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        window.on_window_should_close(cx, |_, cx| {
            cx.default_global::<Projectors>().settings_window = None;
            true
        });
        cx.new(|_| SettingsView)
    });
    if let Ok((handle, _)) = opened {
        cx.default_global::<Projectors>().settings_window = Some(handle);
    }
}

/// The multiview's settings (the design's "Multiview settings").
struct SettingsView;

/// A layout's glyph: its tiles as small boxes in a 42×28 frame.
fn glyph(grid: Grid, on: bool) -> impl IntoElement {
    let colour = if on { tok::text() } else { tok::text_tertiary() };
    let area = multiview::Rect { x: 2.0, y: 2.0, w: 38.0, h: 24.0 };
    div().relative().w(px(42.)).h(px(28.)).children(grid.cells(area, 2.0, 16.0 / 9.0).into_iter().map(move |c| {
        div().absolute().left(px(c.x)).top(px(c.y)).w(px(c.w)).h(px(c.h)).rounded(px(1.)).bg(colour).opacity(0.85)
    }))
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = cx.default_global::<Projectors>().settings.clone();
        let grid = s.grid();
        let layouts = div().flex().gap_2().children(Grid::ALL.into_iter().map(|g| {
            let on = g == grid;
            div()
                .id(SharedString::from(format!("mv-layout-{}", g.key())))
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .on_click(move |_, _, cx| update_settings(cx, |s| s.grid = g.key().into()))
                .child(
                    div()
                        .w_full()
                        .h(px(50.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if on { tok::border_strong() } else { tok::border() })
                        .bg(if on { tok::bg_selected() } else { tok::bg_panel() })
                        .child(glyph(g, on)),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(if on { tok::text() } else { tok::text_secondary() })
                        .child(g.label()),
                )
        }));
        let row = |label: &'static str, tip: Option<&'static str>, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(72.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(label))
                .child(div().flex_1().min_w_0().child(control))
                .children(tip.map(|t| ui::info(SharedString::from(format!("mv-{label}")), t)))
        };
        let toggle = |label: &'static str, on: bool, set: fn(&mut Settings, bool)| {
            ui::switch(SharedString::from(format!("mv-switch-{label}")), on)
                .on_click(move |_, _, cx| update_settings(cx, |s| set(s, !on)))
                .into_any_element()
        };
        let shows_label = match s.shows {
            TileSet::Scenes => "Scenes",
            TileSet::Sources => "Sources",
            TileSet::Custom => "Custom",
        };
        let shows = Button::new("mv-shows")
            .label(shows_label)
            .small()
            .outline()
            .dropdown_caret(true)
            .w_full()
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                for (set, label) in
                    [(TileSet::Scenes, "Scenes"), (TileSet::Sources, "Sources"), (TileSet::Custom, "Custom")]
                {
                    menu = menu.item(
                        PopupMenuItem::new(label)
                            .checked(set == s.shows)
                            .on_click(move |_, _, cx| update_settings(cx, |s| s.shows = set)),
                    );
                }
                menu
            })
            .into_any_element();
        // open it: on the second monitor if there is one, else in a window
        let mons = monitors(cx);
        let second = mons.get(1).map(|m| {
            (
                m.id,
                m.label.split("  ").next().unwrap_or(&m.label).split(" · ").next().unwrap_or("Display 2").to_string(),
            )
        });
        let open_label =
            second.as_ref().map_or_else(|| "Open in a window".to_string(), |(_, n)| format!("Open on {n}"));
        let target = second.map(|(id, _)| id);
        div()
            .size_full()
            .bg(tok::bg_raised())
            .text_color(tok::text())
            .p_4()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(layouts)
            .child(row("Shows", Some("Custom: right-click a tile on the multiview to choose what it shows."), shows))
            .child(row(
                "Tally",
                Some("A red frame marks what is on air, a green frame what is cued next. The frame is drawn inside the tile so it never changes the layout."),
                toggle("Tally", s.tally, |s, v| s.tally = v),
            ))
            .child(row("Names", None, toggle("Names", s.names, |s, v| s.names = v)))
            .child(row(
                "Meters",
                Some("Each tile has the sound of its scene or source. Program shows the mix that is going out."),
                toggle("Meters", s.meters, |s, v| s.meters = v),
            ))
            .child(row("Clock", Some("A slim bar on top: live time, recording time and the time of day."), toggle("Clock", s.clock, |s, v| s.clock = v)))
            .child(div().flex_1())
            .child(
                Button::new("mv-open")
                    .icon(ui::icon("projector"))
                    .label(open_label)
                    .small()
                    .primary()
                    .w_full()
                    .on_click(move |_, _, cx| {
                        open(What::Multiview, target, cx);
                    }),
            )
    }
}
