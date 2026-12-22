//! The dock layout (docs/05-interface-shell.md, "Window anatomy"): every region is a gpui-kit
//! dock panel, so it can be resized, collapsed, tabbed with others or moved. `StudioWindow`
//! keeps the state and handlers; each region's panel renders through it.

use std::sync::Arc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::dock::{BasePanel, DockLayout, DockPlacement, DockSkin, Panel, PanelEvent, panel_handle};
use gpui_kit::*;

use super::StudioWindow;
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Region {
    Hierarchy,
    Scenes,
    Canvas,
    Inspector,
    Assets,
}

/// Every panel the dock arranges (kept so a layout can be built again around them).
#[derive(Clone)]
pub(super) struct DockPanels {
    objects: Entity<ShellPanel>,
    scenes: Entity<ShellPanel>,
    canvas: Entity<ShellPanel>,
    inspector: Entity<ShellPanel>,
    assets: Entity<ShellPanel>,
    mixer: Entity<crate::mixer::MixerDock>,
    outputs: Entity<crate::outputs_panel::OutputsPanel>,
    chat: Entity<crate::chat_panel::ChatPanel>,
    activity: Entity<crate::activity_panel::ActivityPanel>,
    stream: Entity<crate::stream_panel::StreamPanel>,
    automations: Entity<crate::automations_panel::AutomationsPanel>,
    soundboard: Entity<crate::show_panel::SoundboardPanel>,
    notes: Entity<crate::show_panel::NotesPanel>,
    rundown: Entity<crate::show_panel::RundownPanel>,
    ptz: Entity<crate::show_panel::PtzPanel>,
    pub(super) scopes: Entity<super::scopes_panel::ScopesPanel>,
    pub(super) packages: Entity<super::packages::PackagesPanel>,
    pub(super) plugin_panels: Entity<super::plugin_panels::PluginPanels>,
}

/// A panel entity of any kind, as the dock holds it.
trait AnyPanel {
    fn handle(&self) -> Arc<dyn gpui_kit::component::dock::BasePanelView>;
}

impl<P: Panel> AnyPanel for Entity<P> {
    fn handle(&self) -> Arc<dyn gpui_kit::component::dock::BasePanelView> {
        panel_handle(self.clone())
    }
}

impl DockPanels {
    /// Every panel, as the dock holds them.
    fn all(&self) -> Vec<Arc<dyn gpui_kit::component::dock::BasePanelView>> {
        let all: [&dyn AnyPanel; 18] = [
            &self.objects,
            &self.scenes,
            &self.canvas,
            &self.inspector,
            &self.assets,
            &self.mixer,
            &self.outputs,
            &self.chat,
            &self.activity,
            &self.stream,
            &self.automations,
            &self.soundboard,
            &self.notes,
            &self.rundown,
            &self.ptz,
            &self.scopes,
            &self.packages,
            &self.plugin_panels,
        ];
        all.into_iter().map(|p| p.handle()).collect()
    }

    /// The panel called `name` (`BasePanel::panel_name`).
    pub(super) fn by_name(&self, name: &str, cx: &App) -> Option<Arc<dyn gpui_kit::component::dock::BasePanelView>> {
        self.all().into_iter().find(|p| p.panel_name(cx) == name)
    }

    /// Registers each panel under its name, so a saved layout can be loaded onto these very
    /// panels (rather than new ones).
    fn register(&self, cx: &mut App) {
        use gpui_kit::component::dock::register_panel;
        macro_rules! reg {
            ($name:expr, $entity:expr) => {{
                let e = $entity.clone();
                register_panel(cx, $name, move |_, _, _| panel_handle(e.clone()));
            }};
        }
        reg!("layers", self.objects);
        reg!("scenes", self.scenes);
        reg!("canvas", self.canvas);
        reg!("inspector", self.inspector);
        reg!("assets", self.assets);
        reg!("mixer", self.mixer);
        reg!("outputs", self.outputs);
        reg!("chat", self.chat);
        reg!("activity", self.activity);
        reg!("stream", self.stream);
        reg!("automations", self.automations);
        reg!("soundboard", self.soundboard);
        reg!("notes", self.notes);
        reg!("rundown", self.rundown);
        reg!("ptz", self.ptz);
        reg!("scopes", self.scopes);
        reg!("packages", self.packages);
        reg!("plugin-panels", self.plugin_panels);
    }
}

/// Arranges the panels as a mode wants (shell/modes.rs): Edit is the layout the window opens
/// with; Live puts Chat and Activity first and large with the mixer alone below; Minimal
/// leaves the canvas with no side docks.
pub(super) fn populate_dock(
    panels: &DockPanels,
    preset: super::modes::Preset,
    area: &mut gpui_kit::component::dock::DockArea,
    window: &mut Window,
    cx: &mut Context<gpui_kit::component::dock::DockArea>,
) {
    use super::modes::Preset;
    let hook = crate::secrets::open_hook();
    let open_hook = |h: &str| hook.as_deref().is_some_and(|v| v.starts_with(h));
    area.set_center(DockLayout::tabs().panel_view(panel_handle(panels.canvas.clone()), cx), window, cx);
    // the mixer and assets: a dock of their own, so they hide like the side panels
    let mut bottom = DockLayout::tabs().panel_view(panel_handle(panels.mixer.clone()), cx);
    if preset == Preset::Live {
        // live: what runs the show, beside the mixer
        bottom = bottom
            .panel_view(panel_handle(panels.soundboard.clone()), cx)
            .panel_view(panel_handle(panels.rundown.clone()), cx)
            .panel_view(panel_handle(panels.notes.clone()), cx)
            .panel_view(panel_handle(panels.ptz.clone()), cx);
    }
    // Edit (the default) is lean: the mixer with Assets beside it; every other panel is in the
    // Window menu. (A screenshot hook naming one of them gets it here, in front.)
    if preset != Preset::Live {
        bottom = bottom.panel_view(panel_handle(panels.assets.clone()), cx);
        if open_hook("assets") {
            bottom = bottom.active_index(1);
        }
        if let Some(extra) = [
            ("automations", &panels.automations as &dyn AnyPanel),
            ("soundboard", &panels.soundboard),
            ("rundown", &panels.rundown),
            ("notes", &panels.notes),
        ]
        .into_iter()
        .find(|(name, _)| open_hook(name))
        {
            bottom = bottom.panel_view(extra.1.handle(), cx).active_index(2);
        }
    }
    area.set_dock(DockPlacement::Bottom, bottom, window, cx);
    // tall enough for a full channel strip (taller for the audio screenshot hooks); compact when live
    let bottom_h = match preset {
        Preset::Live => 260.,
        _ if open_hook("audio") => 600.,
        _ => 420.,
    };
    area.set_dock_size(DockPlacement::Bottom, px(bottom_h), window, cx);
    area.set_dock(
        DockPlacement::Left,
        DockLayout::v_split()
            .child(DockLayout::tabs().panel_view(panel_handle(panels.objects.clone()), cx), None)
            .child(DockLayout::tabs().panel_view(panel_handle(panels.scenes.clone()), cx), Some(px(300.))),
        window,
        cx,
    );
    // the right dock: Edit has Outputs first and a tall Inspector; Live has Chat first and large
    let right_tabs = match preset {
        Preset::Live => DockLayout::tabs()
            .panel_view(panel_handle(panels.chat.clone()), cx)
            .panel_view(panel_handle(panels.activity.clone()), cx)
            .panel_view(panel_handle(panels.outputs.clone()), cx)
            .panel_view(panel_handle(panels.stream.clone()), cx),
        _ => {
            let tabs = DockLayout::tabs().panel_view(panel_handle(panels.outputs.clone()), cx).panel_view(panel_handle(panels.chat.clone()), cx);
            match hook.as_deref() {
                Some("chat") => tabs.active_index(1),
                Some(h) if h.starts_with("activity") => tabs.panel_view(panel_handle(panels.activity.clone()), cx).active_index(2),
                Some("stream") => tabs.panel_view(panel_handle(panels.stream.clone()), cx).active_index(2),
                _ => tabs,
            }
        }
    };
    area.set_dock(
        DockPlacement::Right,
        match preset {
            // Live: the stream's panels fill the dock; the Inspector steps aside as a tab
            Preset::Live => DockLayout::tabs()
                .panel_view(panel_handle(panels.chat.clone()), cx)
                .panel_view(panel_handle(panels.activity.clone()), cx)
                .panel_view(panel_handle(panels.outputs.clone()), cx)
                .panel_view(panel_handle(panels.stream.clone()), cx)
                .panel_view(panel_handle(panels.inspector.clone()), cx),
            _ => DockLayout::v_split()
                .child(right_tabs, Some(px(320.)))
                .child(DockLayout::tabs().panel_view(panel_handle(panels.inspector.clone()), cx), None),
        },
        window,
        cx,
    );
    area.set_dock_size(DockPlacement::Left, px(260.), window, cx);
    area.set_dock_size(DockPlacement::Right, px(if preset == Preset::Live { 440. } else { 320. }), window, cx);
    // which docks are showing: Edit all of them; Live the right and the bottom; Minimal none
    for (placement, wanted) in [
        (DockPlacement::Left, preset == Preset::Edit),
        (DockPlacement::Right, preset != Preset::Minimal),
        (DockPlacement::Bottom, preset != Preset::Minimal),
    ] {
        if area.is_dock_open(placement) != wanted {
            area.toggle_dock(placement, window, cx);
        }
    }
}

pub(super) struct ShellPanel {
    shell: WeakEntity<StudioWindow>,
    region: Region,
    focus: FocusHandle,
}

impl ShellPanel {
    fn new(shell: Entity<StudioWindow>, studio: Entity<crate::studio::Studio>, region: Region, cx: &mut Context<Self>) -> Self {
        cx.observe(&shell, |_, _, cx| cx.notify()).detach();
        // the workspace changed without the window being asked to redraw (an API call, a
        // remote, an agent): the Inspector follows at once, in a window of its own too
        if region == Region::Inspector {
            let mut seen = studio.read(cx).workspace_changes();
            cx.observe(&studio, move |_, studio, cx| {
                let now = studio.read(cx).workspace_changes();
                if std::mem::replace(&mut seen, now) != now {
                    cx.notify();
                }
            })
            .detach();
        }
        // a live picture is redrawn when it has a new frame (the canvas's rate), not at every
        // display refresh, and only its own panel
        if matches!(region, Region::Canvas | Region::Inspector) {
            cx.spawn(async move |this, cx| {
                let mut seen = 0;
                loop {
                    // (looked at often only while it shows a live picture: none, ten times a second)
                    let wait = if seen == 0 { 100 } else { 8 };
                    cx.background_executor().timer(std::time::Duration::from_millis(wait)).await;
                    let frames = this.update(cx, |p, cx| p.shell.upgrade().map(|s| s.read(cx).live_frames(p.region)));
                    match frames {
                        Ok(Some(n)) if n != seen => {
                            seen = n;
                            let _ = this.update(cx, |p, cx| {
                                cx.notify();
                                // the meters move in the same redraw
                                if p.region == Region::Canvas
                                    && let Some(shell) = p.shell.upgrade()
                                {
                                    let mixer = shell.read(cx).mixer_dock.clone();
                                    crate::mixer::MixerDock::tick_meters(&mixer, cx);
                                }
                            });
                        }
                        Ok(Some(_)) => {}
                        _ => break,
                    }
                }
            })
            .detach();
        }
        Self { shell: shell.downgrade(), region, focus: cx.focus_handle() }
    }
}

impl BasePanel for ShellPanel {
    fn panel_name(&self) -> &'static str {
        match self.region {
            Region::Hierarchy => "layers",
            Region::Scenes => "scenes",
            Region::Canvas => "canvas",
            Region::Inspector => "inspector",
            Region::Assets => "assets",
        }
    }
}

impl Panel for ShellPanel {
    /// None: tabs show `title` (icon and name).
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self.region {
            Region::Hierarchy => ui::panel_title("list-tree", "Hierarchy"),
            Region::Scenes => ui::panel_title("layout-dashboard", "Scenes"),
            Region::Canvas => ui::panel_title("monitor", "Canvas"),
            Region::Inspector => ui::panel_title("sliders-horizontal", "Inspector"),
            Region::Assets => ui::panel_title("folder", "Assets"),
        }
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn toolbar_buttons(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<Vec<Button>> {
        let shell = self.shell.clone();
        let button = move |id: &'static str, icon: &'static str, tip: &'static str| {
            Button::new(id).icon(ui::icon(icon)).ghost().xsmall().tooltip(tip)
        };
        match self.region {
            Region::Hierarchy => {
                let empty = shell.clone();
                Some(vec![
                    button("create-empty", "box", crate::ui::keys_static("Create empty (⇧⌘N)")).on_click(move |_, window, cx| {
                        if let Some(s) = empty.upgrade() {
                            s.update(cx, |w, cx| w.create_empty(None, window, cx));
                        }
                    }),
                    button("add-object", "plus", "Add object").on_click(move |_, window, cx| {
                        if let Some(s) = shell.upgrade() {
                            s.update(cx, |w, cx| w.toggle_add_menu(window, cx));
                        }
                    }),
                ])
            }
            Region::Scenes => {
                let import = shell.clone();
                Some(vec![
                    button("import-obs", "import", "Import OBS scenes…").on_click(move |_, window, cx| {
                        if let Some(s) = import.upgrade() {
                            s.update(cx, |w, cx| w.import_obs(window, cx));
                        }
                    }),
                    button("add-scene", "plus", "Add scene").on_click(move |_, _, cx| {
                        if let Some(s) = shell.upgrade() {
                            s.update(cx, |w, cx| w.add_scene(cx));
                        }
                    }),
                ])
            }
            Region::Assets => {
                let reveal = shell.clone();
                Some(vec![
                    button("reveal-assets", "folder-open", "Show in Finder").on_click(move |_, _, cx| {
                        if let Some(s) = reveal.upgrade() {
                            s.update(cx, |w, cx| w.reveal_assets(cx));
                        }
                    }),
                    button("import-assets", "plus", "Import files…").on_click(move |_, window, cx| {
                        if let Some(s) = shell.upgrade() {
                            s.update(cx, |w, cx| w.import_assets(window, cx));
                        }
                    }),
                ])
            }
            Region::Canvas | Region::Inspector => None,
        }
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    /// The canvas: its preview is drawn under the window's UI (native_preview), showing
    /// through where the canvas paints nothing.
    fn transparent(&self, _: &App) -> bool {
        self.region == Region::Canvas && crate::native_preview::on()
    }
}

impl EventEmitter<PanelEvent> for ShellPanel {}

impl Focusable for ShellPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ShellPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shell) = self.shell.upgrade() else { return div().into_any_element() };
        let region = self.region;
        shell.update(cx, |w, cx| {
            let workspace = w.studio.read(cx).workspace().clone();
            w.motion_frame.set(false);
            crate::ui::motion::drawn(match region {
                Region::Hierarchy => 1,
                Region::Scenes => 2,
                Region::Canvas => 3,
                Region::Inspector => 4,
                Region::Assets => 5,
            });
            let body = match region {
                Region::Hierarchy => w.hierarchy_panel(&workspace, cx).into_any_element(),
                Region::Scenes => w.scenes_panel(&workspace, cx).into_any_element(),
                // (in the main window while it's in a window of its own, or full screen: where it is)
                Region::Canvas if w.canvas_out && w.main_window == Some(window.window_handle()) => w.canvas_away(cx).into_any_element(),
                Region::Canvas => w.canvas_panel(&workspace, cx).into_any_element(),
                Region::Inspector => {
                    w.ensure_colour_pickers(window, cx);
                    w.inspector(&workspace, cx).into_any_element()
                }
                Region::Assets => w.assets_panel(&workspace, cx).into_any_element(),
            };
            // something in it is still moving: draw it again next frame (only then)
            if w.motion_frame.take() {
                window.request_animation_frame();
            }
            body
        })
    }
}

impl StudioWindow {
    /// A canvas panel of its own for the canvas's window (the dock's stays in the dock, drawn
    /// only in this window: a view drawn in two windows is redrawn only in the last one).
    pub(super) fn new_canvas_panel(&self, cx: &mut Context<Self>) -> Arc<dyn gpui_kit::component::dock::BasePanelView> {
        let (me, studio) = (cx.entity(), self.studio.clone());
        panel_handle(cx.new(|cx| ShellPanel::new(me, studio, Region::Canvas, cx)))
    }

    /// Builds the dock on first render (panels need this window's entity).
    pub(super) fn ensure_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock.is_some() {
            return;
        }
        let (me, studio) = (cx.entity(), self.studio.clone());
        let panel =
            |region: Region, cx: &mut Context<Self>| cx.new(|cx| ShellPanel::new(me.clone(), studio.clone(), region, cx));
        let panels = DockPanels {
            objects: panel(Region::Hierarchy, cx),
            scenes: panel(Region::Scenes, cx),
            canvas: panel(Region::Canvas, cx),
            inspector: panel(Region::Inspector, cx),
            assets: panel(Region::Assets, cx),
            mixer: self.mixer_dock.clone(),
            outputs: self.outputs.clone(),
            chat: self.chat.clone(),
            activity: self.activity.clone(),
            stream: self.stream.clone(),
            automations: self.automations_panel.clone(),
            soundboard: cx.new(|cx| crate::show_panel::SoundboardPanel::new(self.studio.clone(), cx)),
            notes: cx.new(|cx| crate::show_panel::NotesPanel::new(self.studio.clone(), cx)),
            rundown: cx.new(|cx| crate::show_panel::RundownPanel::new(self.studio.clone(), cx)),
            ptz: cx.new(|cx| crate::show_panel::PtzPanel::new(self.studio.clone(), cx)),
            scopes: {
                let shell = cx.entity().downgrade();
                cx.new(|cx| super::scopes_panel::ScopesPanel::new(shell, cx))
            },
            packages: {
                let (shell, studio) = (cx.entity(), self.studio.clone());
                cx.new(|cx| super::packages::PackagesPanel::new(shell, studio, window, cx))
            },
            plugin_panels: cx.new(|cx| super::plugin_panels::PluginPanels::new(window, cx)),
        };
        // the look and tab menu every dock shares (shell/dock_windows: floating windows too)
        let (dock, skin) = DockSkin::dock_area("lightair-studio", Some(1), window, cx);
        Self::dress_area(&skin, cx.entity().downgrade(), cx);
        // the panels a saved layout can name (shell/modes.rs loads them back by name)
        panels.register(cx);
        dock.update(cx, |area, cx| populate_dock(&panels, super::modes::Preset::Edit, area, window, cx));
        self.dock_panels = Some(panels);
        self.dock = Some(dock.clone());
        self.register_shell(cx);
        // The arrangement last used on these displays comes back (a hook can ask for a mode
        // to look at instead).
        let hook = crate::secrets::open_hook();
        match hook.as_deref().and_then(|h| h.strip_prefix("mode:")) {
            Some(name) => {
                let name = name.to_string();
                // "roundtrip": Live saved as a layout, Edit, then the saved layout back
                if name == "roundtrip" {
                    self.switch_mode("Live", window, cx);
                    self.save_layout_as_mode(cx);
                    self.switch_mode("Edit", window, cx);
                    self.switch_mode("Layout 1", window, cx);
                } else {
                    self.switch_mode(&name, window, cx);
                }
                if let Some(area) = &self.dock {
                    let a = area.read(cx);
                    tracing::info!(
                        mode = name,
                        left = a.is_dock_open(DockPlacement::Left),
                        right = a.is_dock_open(DockPlacement::Right),
                        bottom = a.is_dock_open(DockPlacement::Bottom),
                        right_size = ?a.dock_size(DockPlacement::Right),
                        "CHECK mode"
                    );
                }
            }
            None if hook.is_none() => {
                let restored = self.last_arrangement(cx).is_some_and(|last| self.apply_arrangement(last, window, cx));
                if !restored {
                    let mode = self.current_mode(cx);
                    match super::modes::Preset::ALL.into_iter().find(|p| p.name() == mode) {
                        Some(preset) => self.apply_preset(preset, window, cx),
                        None => self.switch_mode(&mode, window, cx),
                    }
                }
            }
            None => {}
        }
        // followed from now on: what's dropped on it from other windows, and its changes
        self.watch_area(&dock, cx);
        self.refresh_window_menu(cx);
        // Development: open a dialog on launch for screenshots (no clicking needed). Test copies
        // only (`secrets::open_hook`): `Ok` with the hook given.
        match hook.ok_or(()).as_deref() {
            Ok("add-object") => self.open_add_object(window, cx),
            // a check script steps the window through states (shell/check_driver.rs)
            Ok("check-driver") => self.start_check_driver(window, cx),
            // a group shown ("add-object:widgets"), or a search typed ("add-object:?chat")
            Ok(hook) if hook.starts_with("add-object:") => {
                self.open_add_object(window, cx);
                self.add_object_hook(&hook[11..], window, cx);
            }
            // panels shown, dragged between windows and closed (shell/dock_windows)
            Ok("dock-windows") => self.start_dock_check(window, cx),
            // a tab dragged inside this window ("dock-drag:1338,60>1432,600", in points), held
            // over its drop a while, then dropped; the right dock's layout logged
            Ok(hook) if hook.starts_with("dock-drag:") => {
                // (with LIGHTAIR_TEST_EVENTS: the widgets and Activity filled in meanwhile)
                self.send_test_events(window, cx);
                let nums: Vec<f32> = hook[10..].split([',', '>']).filter_map(|n| n.parse().ok()).collect();
                if let [x0, y0, x1, y1] = nums[..] {
                    cx.spawn_in(window, async move |this, cx| {
                        let executor = cx.background_executor().clone();
                        let wait = |ms| executor.timer(std::time::Duration::from_millis(ms));
                        wait(6000).await;
                        let at = |x: f32, y: f32| point(px(x), px(y));
                        let send = |cx: &mut AsyncWindowContext, e: PlatformInput| {
                            let _ = cx.update(|window, cx| window.dispatch_event(e, cx));
                        };
                        let left = Some(MouseButton::Left);
                        send(cx, PlatformInput::MouseMove(MouseMoveEvent { position: at(x0, y0), pressed_button: None, modifiers: Modifiers::default() }));
                        send(cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: at(x0, y0), modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                        for i in 1..=20 {
                            let t = i as f32 / 20.;
                            send(cx, PlatformInput::MouseMove(MouseMoveEvent { position: at(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t), pressed_button: left, modifiers: Modifiers::default() }));
                            wait(30).await;
                        }
                        tracing::info!("CHECK dock-drag holding");
                        wait(8000).await;
                        send(cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: at(x1, y1), modifiers: Modifiers::default(), click_count: 1 }));
                        // (a hidden window draws on input: a few moves for a fresh frame)
                        for i in 0..10 {
                            send(cx, PlatformInput::MouseMove(MouseMoveEvent { position: at(x1 - 200. - i as f32, y1), pressed_button: None, modifiers: Modifiers::default() }));
                            wait(100).await;
                        }
                        let _ = this.update(cx, |this, cx| {
                            if let Some(dock) = &this.dock {
                                let area = dock.read(cx);
                                for p in [DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom] {
                                    if let Some(tree) = area.layout(p) {
                                        tracing::info!(region = ?p, layout = ?tree.root(), "CHECK dock-drag");
                                    }
                                }
                            }
                        });
                    })
                    .detach();
                }
            }
            // LIGHTAIR_TEST_EVENTS sent to the widgets already in the show (screenshots)
            Ok("test-events") => self.send_test_events(window, cx),
            // a Studio take of the program while this window shows the Library, then the Editor
            // (its screen pointed at Lightair itself: an app demo with nobody else's screen)
            Ok("studio-take-self") => {
                // the program's screen pointed at this window (only it, not the desktop around it),
                // once the system lists it; then a take while the Library, then the Editor, show
                cx.spawn(async move |this, cx| {
                    use lightair_model::kinds::{SCREEN, WINDOW};
                    let mut own = None;
                    for _ in 0..40 {
                        cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                        own = lightair_host::displays::screen_options(WINDOW, "window").into_iter().map(|(_, v)| v).find(|v| {
                            lightair_platform::apps::is_own_window(&v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string()))
                        });
                        if own.is_some() {
                            break;
                        }
                    }
                    let Some(own) = own else {
                        tracing::warn!("CHECK studio-take-self: this window isn't listed");
                        return;
                    };
                    let started = this.update(cx, |this, cx| {
                        let p = this.studio.read(cx).workspace().clone();
                        let screen = p.program.and_then(|s| p.scene(s)).and_then(|scene| {
                            scene.flatten().objects.iter().filter_map(|o| o.source).find_map(|s| p.sources.get(&s).filter(|s| s.kind == SCREEN).map(|s| s.id))
                        });
                        let Some(screen) = screen else { return false };
                        let mut settings = super::screen_pick::settings(WINDOW, &own);
                        settings["cursor"] = true.into();
                        settings["hide_obs"] = false.into();
                        this.exec(lightair_model::Command::SetSourceSettings { source: screen, settings }, cx);
                        this.show_place(super::Place::Library, cx);
                        true
                    });
                    if !started.unwrap_or(false) {
                        tracing::warn!("CHECK studio-take-self: no screen in the program");
                        return;
                    }
                    cx.background_executor().timer(std::time::Duration::from_millis(2500)).await;
                    let _ = this.update(cx, |this, cx| this.record_raw_check(cx));
                    cx.background_executor().timer(std::time::Duration::from_secs(6)).await;
                    let _ = this.update(cx, |this, cx| this.show_place(super::Place::Editor, cx));
                    cx.background_executor().timer(std::time::Duration::from_secs(7)).await;
                    let _ = this.update(cx, |this, cx| {
                        this.record_raw_check(cx);
                        this.show_place(super::Place::Live, cx);
                    });
                    tracing::info!("CHECK studio-take-self: done");
                })
                .detach();
            }
            // every format side by side, with LIGHTAIR_TEST_EVENTS sent (screenshots)
            Ok("side-by-side") => {
                self.side_by_side = true;
                self.send_test_events(window, cx);
            }
            // a vertical format added beside the landscape one, side by side (screenshots)
            Ok("add-vertical") => {
                self.add_vertical(cx);
                self.send_test_events(window, cx);
            }
            // the canvas full screen ("fullscreen-back": then back after a few seconds)
            Ok(hook @ ("fullscreen" | "fullscreen-back")) => {
                // (in front, as when it's asked for by hand: full screen is the active app's)
                cx.activate(true);
                self.toggle_canvas_fullscreen(window, cx);
                if hook.ends_with("-back") {
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                        let _ = this.update_in(cx, |this, window, cx| this.toggle_canvas_fullscreen(window, cx));
                        cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                        let _ = this.update_in(cx, |_, window, _| window.activate_window());
                    })
                    .detach();
                }
            }
            // a panel in a window of its own ("popout-chat")
            Ok(hook) if hook.starts_with("popout-") => {
                // ("…-back": then back in the dock after a few seconds)
                let name = hook[7..].trim_end_matches("-back");
                if let Some(panel) = self.docked_panel(name, cx) {
                    self.pop_out(panel, window, cx);
                }
                if hook.ends_with("-back") {
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                        StudioWindow::all_back(this.clone(), cx);
                        // in front, as when it's brought back by hand (a window hidden behind
                        // others isn't drawn)
                        let _ = this.update_in(cx, |_, window, _| window.activate_window());
                    })
                    .detach();
                }
            }
            // a text object being typed into on the canvas
            Ok("canvas-text") => {
                self.add_text(cx);
                let studio = self.studio.read(cx);
                let w = studio.workspace().clone();
                let found = studio.selected_scene.and_then(|s| w.scene(s)).zip(studio.selected_object).and_then(|(scene, o)| scene.object(o).and_then(|o| o.source.map(|s| (o.id, s))));
                let canvas = w.primary_canvas().id;
                if let Some((object, source)) = found {
                    self.start_canvas_text(object, source, canvas, window, cx);
                }
            }
            // a platform's sign-in window (kept open until closed)
            Ok(hook) if hook.starts_with("signin-") => {
                static KEPT: parking_lot::Mutex<Option<Box<dyn lightair_live::pages::Page>>> = parking_lot::Mutex::new(None);
                let closed: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(|| tracing::info!("CHECK sign-in window closed"));
                if let Some(url) = crate::secrets::hook_var("LIGHTAIR_SIGNIN_URL") {
                    *KEPT.lock() = Some(crate::chat_panel::window_page(&url, closed));
                } else {
                    match lightair_live::accounts::sign_in(&hook[7..], closed) {
                        Ok(page) => *KEPT.lock() = Some(page),
                        Err(e) => tracing::warn!(%e, "CHECK sign-in"),
                    }
                }
            }
            // recipes added (and an alert box, for their voice), then the test events sent
            Ok(hook) if hook.starts_with("automations-") => {
                for key in hook[12..].split(',') {
                    if let Some(a) = lightair_automation::recipes::make(key) {
                        self.automations.set(a);
                    }
                }
                self.add_widget("alert-box", None, window, cx);
                self.send_test_events(window, cx);
            }
            // a widget added and selected; LIGHTAIR_TEST_EVENTS ("sub,paid,…") then sent to it
            // a widget added and selected, Source and Transform folded so its settings show
            // ("inspect-widget-goal:code": its code made its own; ":folder", kept in a folder too)
            Ok(hook) if hook.starts_with("inspect-widget-") => {
                let (kind, code) = hook[15..].split_once(':').unwrap_or((&hook[15..], ""));
                self.add_widget(kind, None, window, cx);
                self.collapsed.borrow_mut().extend(["Source", "Transform"]);
                // (":css": custom CSS given to it, as the field does when left)
                if code == "css" {
                    let source = {
                        let s = self.studio.read(cx);
                        let w = s.workspace();
                        s.selected_scene.and_then(|id| w.scene(id)).and_then(|sc| s.selected_object.and_then(|o| sc.object(o))).and_then(|o| o.source)
                    };
                    if let Some(id) = source {
                        self.set_web_css(id, "body { outline: 4px solid lime; }".into(), cx);
                    }
                }
                // (":twitch+youtube": listening to those platforms only)
                if code.contains('+') {
                    self.set_selected_widget_platforms(code.split('+').map(str::to_string).collect(), cx);
                }
                // (":large": in the large code editor, once its editors are made)
                if code == "large" {
                    self.customize_selected_widget(false, cx);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                        let _ = this.update(cx, |this, cx| this.expand_selected_code(cx));
                    })
                    .detach();
                }
                if code == "code" || code == "folder" {
                    self.customize_selected_widget(code == "folder", cx);
                    // scrolled to the code
                    self.inspector_scroll.set_offset(point(px(0.), px(-2000.)));
                }
            }
            Ok(hook) if hook.trim_start_matches("activity-").starts_with("widget-") => {
                for kind in hook.trim_start_matches("activity-")[7..].split(',') {
                    match kind.strip_prefix("import:") {
                        Some(dir) => match lightair_widgets::import_folder(std::path::Path::new(dir)) {
                            Ok(custom) => self.add_widget("custom", Some(custom), window, cx),
                            Err(e) => tracing::warn!(%e, "widget import"),
                        },
                        None => self.add_widget(kind, None, window, cx),
                    }
                }
                self.send_test_events(window, cx);
            }
            Ok(open @ ("add-display" | "add-window" | "add-app")) => {
                self.open_add_object(window, cx);
                self.pick_screen(open.trim_start_matches("add-"), window, cx);
            }
            Ok("settings") => self.toggle_settings(cx),
            // the first destination's sheet open (Dual Format's card, for screenshots; "-more":
            // its caps shown)
            Ok(hook @ ("dest-edit" | "dest-edit-more")) => {
                let more = hook.ends_with("-more");
                if let Some(id) = self.studio.read(cx).workspace().outputs.destinations.first().map(|d| d.id) {
                    self.outputs.update(cx, |o, cx| if more { o.open_edit_with_more(id, window, cx) } else { o.open_edit(id, window, cx) });
                }
            }
            // going live a few seconds after launch, the Go live sheet skipped, and ending a while
            // later ("go-live:<start s>:<end s>"; local checks against Stream Check); with
            // "+dest-edit", the first destination's sheet opened after it (its card's last plan)
            Ok(hook) if hook.starts_with("go-live") => {
                let then_edit = hook.ends_with("+dest-edit");
                let hook = hook.trim_end_matches("+dest-edit");
                // "+accept": a platform's caution answered with Go live anyway, 12 s after it shows
                let accept = hook.ends_with("+accept");
                let hook = hook.trim_end_matches("+accept");
                let mut nums = hook.split(':').skip(1).filter_map(|n| n.parse::<u64>().ok());
                let (start, end) = (nums.next().unwrap_or(6), nums.next());
                // a test key for the first destination, only in a workspace opened for this
                // (LIGHTAIR_PROJECT), kept for the run and removed after it
                let first = self.studio.read(cx).workspace().outputs.destinations.first().map(|d| d.id);
                let test_key = crate::secrets::hook_var("LIGHTAIR_TEST_KEY").filter(|_| std::env::var_os("LIGHTAIR_PROJECT").is_some());
                if let (Some(id), Some(key)) = (first, &test_key) {
                    let _ = crate::secrets::set_stream_key(id, key);
                }
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(start)).await;
                    let _ = this.update(cx, |this, cx| this.studio.update(cx, |s, cx| s.go_live(cx)));
                    if accept {
                        for _ in 0..40 {
                            cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                            if crate::enhanced::held().is_some() {
                                break;
                            }
                        }
                        cx.background_executor().timer(std::time::Duration::from_secs(12)).await;
                        crate::enhanced::answer(true);
                    }
                    if let Some(end) = end {
                        cx.background_executor().timer(std::time::Duration::from_secs(end.saturating_sub(start))).await;
                        let _ = this.update(cx, |this, cx| this.studio.update(cx, |s, cx| s.end_stream(cx)));
                        if let (Some(id), Some(_)) = (first, &test_key) {
                            crate::secrets::delete_stream_key(id);
                        }
                        if let Some(id) = first.filter(|_| then_edit) {
                            let _ = this.update_in(cx, |this, window, cx| this.outputs.update(cx, |o, cx| o.open_edit(id, window, cx)));
                        }
                    }
                })
                .detach();
            }
            Ok("virtual-camera-on") => self.studio.update(cx, |s, cx| s.toggle_virtual_camera(cx)),
            Ok("bottom-closed") => {
                if let Some(dock) = self.dock.clone() {
                    dock.update(cx, |area, cx| area.toggle_dock(DockPlacement::Bottom, window, cx));
                }
            }
            Ok("shortcut-capture") => {
                // Settings › Shortcuts listening for a key, then Esc sent through the window (no
                // shortcut saved): whether it reached Settings, logged
                self.open_settings(super::settings::Page::Shortcuts, cx);
                self.shortcut_capture = Some(crate::shortcuts::GlobalAction::FollowZoom);
                window.focus(&self.settings_focus, cx);
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
                    let before = this.update(cx, |this, _| this.shortcut_capture.is_some()).unwrap_or(false);
                    let _ = this.update_in(cx, |this, window, cx| {
                        tracing::info!(settings_focused = this.settings_focus.is_focused(window), root = this.focus.is_focused(window), within = this.settings_focus.contains_focused(window, cx), "CHECK focus before");
                    });
                    let _ = cx.update(|window, cx| window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx));
                    let _ = this.update_in(cx, |this, window, _| {
                        tracing::info!(listening = before, after_escape = this.shortcut_capture.is_some(), back_to_window = this.focus.is_focused(window), "CHECK settings key");
                    });
                })
                .detach();
            }
            Ok(hook) if hook.starts_with("settings-") => {
                use super::settings::Page;
                let page = match &hook[9..] {
                    "audio" => Page::Audio,
                    "camera" => Page::Camera,
                    "recording" => Page::Recording,
                    "streaming" => Page::Streaming,
                    "clips" => Page::Clips,
                    "canvases" | "canvases-edit" => Page::Canvases,
                    "shortcuts" => Page::Shortcuts,
                    "remote" => Page::Remote,
                    "connections" => Page::Connections,
                    "permissions" => Page::Permissions,
                    "about" => Page::About,
                    _ => Page::General,
                };
                if page == Page::Audio {
                    self.headphones_devices =
                        self.studio.read(cx).engine().call(|_| lightair_host::monitoring::devices());
                }
                if hook == "settings-canvases-edit" {
                    let id = self.studio.read(cx).workspace().primary_canvas().id;
                    self.edit_canvas(id, window, cx);
                }
                self.open_settings(page, cx);
            }
            Ok("palette") => self.open_palette(window, cx),
            Ok("scene-screen") => {
                // the first screen of the scene in the Inspector, its zoom on (by a key)
                self.show_place(super::Place::Live, cx);
                let scene = self.studio.read(cx).selected_scene;
                if let Some(scene) = scene {
                    let look = lightair_model::ScreenZoomPointer { zoom: lightair_model::ScreenZoomPointer::ZOOM_TOGGLE, ..Default::default() };
                    self.exec(lightair_model::Command::SetScreenZoomPointer { scene, object: None, screen: Some(look) }, cx);
                    let screen = self.studio.read(cx).workspace().scene(scene).and_then(|s| s.objects.iter().find(|o| o.screen.is_some())).map(|o| o.id);
                    self.select_object(screen, cx);
                }
            }
            Ok("library") => self.show_place(super::Place::Library, cx),
            Ok(hook @ ("new-workspace" | "new-workspace-live")) => {
                // a second workspace, made and opened in place, then the Library (or Live)
                self.new_workspace("Second show", cx);
                if hook == "new-workspace" {
                    self.show_place(super::Place::Library, cx);
                }
            }
            // the Editor with the newest recording, then its export panel ("editor-export:4": on
            // the fifth preset)
            Ok(hook) if hook.starts_with("editor-export") => {
                if let Some(dir) = self.studio.read(cx).workspace_dir() {
                    let index = lightair_store::recordings::Index::load(&dir);
                    if let Some(item) = index.newest_first().first() {
                        let id = item.id;
                        self.show_place(super::Place::Editor, cx);
                        self.editor.update(cx, |e, cx| e.add_item(id, cx));
                    }
                }
                let preset = hook.split_once(':').and_then(|(_, n)| n.parse().ok());
                let editor = self.editor.clone();
                cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                    // in front, as when it's opened by hand (a window behind others isn't drawn)
                    let _ = cx.update(|window, cx| {
                        cx.activate(true);
                        window.activate_window();
                        editor.update(cx, |e, cx| e.hook_export(preset, cx));
                    });
                })
                .detach();
            }
            Ok("editor-latest") => {
                // the Editor with the workspace's newest recording added to a workspace
                if let Some(dir) = self.studio.read(cx).workspace_dir() {
                    let index = lightair_store::recordings::Index::load(&dir);
                    if let Some(item) = index.newest_first().first() {
                        let id = item.id;
                        self.show_place(super::Place::Editor, cx);
                        self.editor.update(cx, |e, cx| e.add_item(id, cx));
                    }
                }
            }
            Ok("screen-layouts") => {
                // the layout scenes, the display blank (an app that isn't there), Screen on air
                let p = self.studio.read(cx).workspace().clone();
                if let Some(display) = p.sources.values().find(|i| i.kind == lightair_model::kinds::SCREEN) {
                    let s = serde_json::json!({"mode": lightair_model::kinds::APP, "app": "app.lightair.nothing"});
                    self.exec(lightair_model::Command::SetSourceSettings { source: display.id, settings: s }, cx);
                }
                self.add_screen_layouts(cx);
                let p = self.studio.read(cx).workspace().clone();
                if let Some(scene) = p.scenes.iter().find(|s| s.name == "Screen") {
                    self.exec(lightair_model::Command::SetProgram { scene: Some(scene.id) }, cx);
                    self.studio.update(cx, |s, _| s.select_scene(scene.id));
                }
            }
            Ok("studio-take") => {
                // a 4-second take of the Main scene, its display pointed at an app that isn't
                // there (nobody's screen in the files), into a folder beside the workspace
                let p = self.studio.read(cx).workspace().clone();
                let mut settings = p.outputs.recording.clone();
                if let Some(dir) = self.studio.read(cx).workspace_dir().and_then(|d| d.parent().map(|p| p.join("shot-recordings"))) {
                    settings.folder = Some(dir);
                }
                self.exec(lightair_model::Command::SetRecordingSettings { settings }, cx);
                if let Some(display) = p.sources.values().find(|i| i.kind == lightair_model::kinds::SCREEN) {
                    let s = serde_json::json!({"mode": lightair_model::kinds::APP, "app": "app.lightair.nothing", "cursor": false});
                    self.exec(lightair_model::Command::SetSourceSettings { source: display.id, settings: s }, cx);
                }
                if let Some(main) = p.scenes.iter().find(|s| s.name == "Main") {
                    self.exec(lightair_model::Command::SetProgram { scene: Some(main.id) }, cx);
                }
                self.record_raw_check(cx);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(8)).await;
                    let _ = this.update(cx, |this, cx| this.record_raw_check(cx));
                })
                .detach();
            }
            Ok("cursor") => {
                // the drawn pointer, big, on the background colour (not on a screen capture: no
                // one's screen in the picture)
                let p = self.studio.read(cx).workspace().clone();
                if let Some(bg) = p.sources.values().find(|i| i.name == "Background") {
                    let mut e = lightair_model::catalog::def(lightair_model::catalog::POINTER_KIND).unwrap().create();
                    e.settings["size"] = serde_json::json!(4.0);
                    e.settings["idle_s"] = serde_json::json!(0.0);
                    self.exec(lightair_model::Command::AddSourceEffect { source: bg.id, effect: e, index: None }, cx);
                }
                // the logo sits where the pointer usually is
                if let Some(scene) = p.program.and_then(|s| p.scene(s)) {
                    let f = p.primary_canvas().id;
                    for l in scene.objects.iter().filter(|l| l.name == "Logo") {
                        self.exec(lightair_model::Command::SetObjectVisible { scene: scene.id, object: l.id, canvas: f, visible: false }, cx);
                    }
                }
            }
            Ok("editor") => self.show_place(super::Place::Editor, cx),
            Ok(hook @ ("editor-proxy" | "editor-play")) => {
                self.show_place(super::Place::Editor, cx);
                let play = hook == "editor-play";
                self.editor.update(cx, |e, cx| e.hook_speed(play, cx));
            }
            Ok("editor-ghost") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_ghost(cx));
            }
            Ok("library-inside") => {
                self.show_place(super::Place::Library, cx);
                self.library.update(cx, |l, cx| l.hook_inside(cx));
            }
            Ok("editor-take-open") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_open_studio_take(cx));
            }
            Ok("editor-trim") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_trim(cx));
            }
            Ok("editor-zooms") => {
                // the newest recording in a workspace, then a zoom added on its zoom track
                if let Some(dir) = self.studio.read(cx).workspace_dir() {
                    let index = lightair_store::recordings::Index::load(&dir);
                    if let Some(item) = index.newest_first().first() {
                        let id = item.id;
                        self.show_place(super::Place::Editor, cx);
                        self.editor.update(cx, |e, cx| e.add_item(id, cx));
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_millis(2500)).await;
                            let _ = this.update(cx, |this, cx| this.editor.update(cx, |e, cx| e.hook_zooms(cx)));
                        })
                        .detach();
                    }
                }
            }
            Ok("editor-alone") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_alone(cx));
            }
            Ok("editor-tools") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_tools(cx));
            }
            // the Library's first card played in its player
            Ok("library-play") => {
                self.show_place(super::Place::Library, cx);
                self.library.update(cx, |l, cx| l.hook_play(cx));
            }
            Ok("library-pick") => {
                self.show_place(super::Place::Library, cx);
                self.library.update(cx, |l, cx| l.hook_pick(cx));
            }
            Ok("editor-more") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_more(cx));
            }
            Ok("editor-sound") => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.hook_sound(cx));
            }
            Ok(hook @ ("editor-grids" | "editor-grids-2")) => {
                self.show_place(super::Place::Editor, cx);
                let second = hook == "editor-grids-2";
                self.editor.update(cx, |e, cx| e.hook_grids(second, cx));
            }
            Ok(hook @ ("editor-looks" | "editor-looks-2")) => {
                self.show_place(super::Place::Editor, cx);
                let second = hook == "editor-looks-2";
                self.editor.update(cx, |e, cx| e.hook_looks(second, cx));
            }
            Ok("library-record") => {
                // a short recording (into a folder beside the workspace, not the user's), a
                // marker, then the Library once it's in
                let mut settings = self.studio.read(cx).workspace().outputs.recording.clone();
                if let Some(dir) = self.studio.read(cx).workspace_dir().and_then(|d| d.parent().map(|p| p.join("shot-recordings"))) {
                    settings.folder = Some(dir);
                }
                self.exec(lightair_model::Command::SetRecordingSettings { settings }, cx);
                self.studio.update(cx, |s, cx| s.toggle_recording(cx));
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                    let _ = this.update(cx, |this, cx| this.studio.update(cx, |s, cx| s.add_marker(cx)));
                    cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                    let _ = this.update(cx, |this, cx| this.studio.update(cx, |s, cx| s.toggle_recording(cx)));
                    cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                    let _ = this.update(cx, |this, cx| this.show_place(super::Place::Library, cx));
                })
                .detach();
            }
            Ok("perf") => self.perf_open = true,
            Ok("two-canvases") => self.add_canvas(lightair_model::Canvas::vertical(), cx),
            Ok("dests") => {
                // Sample destinations (no keys) to see the list.
                for (name, server, platform, on) in [
                    ("YouTube", "rtmps://a.rtmps.youtube.com:443/live2", "youtube", true),
                    ("Twitch", "rtmp://aps10.contribute.live-video.net/app/", "twitch", true),
                    ("Kick", "rtmps://example.global-contribute.live-video.net/app/", "kick", false),
                ] {
                    let destination = lightair_model::Destination {
                        id: lightair_model::Id::new(),
                        name: name.into(),
                        server: server.into(),
                        enabled: on,
                        canvas: None,
                        platform: Some(platform.into()),
                        encoding: None,
                        audio_mix: None,
                        vod_mix: None,
                        chat: None,
                        options: Default::default(),
                    };
                    self.exec(lightair_model::Command::AddDestination { destination }, cx);
                }
            }
            Ok("edit-dest") => {
                let destination = lightair_model::Destination {
                    id: lightair_model::Id::new(),
                    name: "Twitch".into(),
                    server: "rtmp://aps10.contribute.live-video.net/app/".into(),
                    enabled: true,
                    canvas: None,
                    platform: Some("twitch".into()),
                    encoding: Some(lightair_model::Encoding {
                        bitrate_kbps: 8000,
                        height: Some(720),
                        ..Default::default()
                    }),
                    audio_mix: None,
                    vod_mix: None,
                    chat: None,
                    options: Default::default(),
                };
                let id = destination.id;
                self.exec(lightair_model::Command::AddDestination { destination }, cx);
                self.outputs.update(cx, |o, cx| o.open_edit(id, window, cx));
            }
            Ok("dest-tiktok-vertical") => {
                if let Some(p) = crate::platforms::by_id("tiktok") {
                    self.outputs.update(cx, |o, cx| {
                        o.choose(p, window, cx);
                        o.request_vertical(cx);
                    });
                }
            }
            Ok(hook) if hook.starts_with("dest-search-") => {
                self.outputs.update(cx, |o, cx| o.open_picker(window, cx));
                self.outputs.update(cx, |o, cx| o.type_search(&hook[12..], window, cx));
            }
            Ok(hook) if hook.starts_with("dest-") => match crate::platforms::by_id(&hook[5..]) {
                Some(p) => self.outputs.update(cx, |o, cx| o.choose(p, window, cx)),
                None => self.outputs.update(cx, |o, cx| o.open_picker(window, cx)),
            },
            Ok("rename") => {
                // Rename the top object to "Renamed" and press Enter, as a person would.
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
                self.rename_selection(window, cx);
                if let Some(r) = &self.renaming {
                    r.input.update(cx, |i, cx| i.set_value("Renamed", window, cx));
                }
                cx.spawn_in(window, async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    let _ = cx.update(|window, cx| {
                        window.dispatch_keystroke(gpui_kit::Keystroke::parse("enter").unwrap(), cx);
                    });
                })
                .detach();
            }
            Ok("source") => {
                let source = {
                    let s = self.studio.read(cx);
                    s.workspace().sources.values().find(|i| i.kind == lightair_model::kinds::SCREEN).map(|i| i.id)
                };
                if let Some(id) = source {
                    self.open_source_picker(id, window, cx);
                }
            }
            Ok("crop") => {
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
                self.crop_mode = top;
            }
            Ok("assets") => {
                // A prefab from the top object, and an instance of it.
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                if let Some(top) = top {
                    self.select_object(Some(top), cx);
                    self.save_prefab(top, cx);
                    let assets = self.assets(cx);
                    if let Some(a) = assets.iter().find(|a| a.kind == super::assets::AssetKind::Prefab) {
                        self.place_asset(
                            &a.clone(),
                            super::assets::Placement::At(
                                self.canvas_id(&self.studio.read(cx).workspace().clone()),
                                (400.0, 300.0),
                            ),
                            cx,
                        );
                    }
                }
            }
            Ok("group") => {
                // The top two objects into a group, then an empty inside it.
                let top: Vec<lightair_model::Id> = {
                    let s = self.studio.read(cx);
                    s.selected_scene
                        .and_then(|id| s.workspace().scene(id))
                        .map(|sc| sc.objects.iter().rev().take(2).map(|l| l.id).collect())
                        .unwrap_or_default()
                };
                self.studio.update(cx, |s, _| {
                    s.selected_object = top.first().copied();
                    s.also_selected = top.iter().skip(1).copied().collect();
                });
                self.group_selection(window, cx);
                self.renaming = None;
            }
            Ok("zoom") => {
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
                self.zoom = 2.5;
                self.pan = (-700.0, -350.0);
            }
            // the top object selected, its Inspector showing ("inspect-shape": rounded, with a border)
            Ok(hook @ ("inspect" | "inspect-shape")) => {
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
                if hook == "inspect-shape" {
                    self.inspect_shape_hook(cx);
                }
            }
            Ok("gizmo") => {
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
                self.rotate_tool = true;
            }
            Ok(hook @ ("fx-stack" | "fx-sheet" | "fx-shape" | "fx-none" | "fx-bg" | "fx-system" | "fx-system-remove" | "fx-key" | "fx-key-open")) => {
                // A picture with a few effects, its stack open (or the catalog over it).
                let board = concat!(env!("CARGO_MANIFEST_DIR"), "/../../branding/final/board.png");
                self.add_source_object("Board", "image_source", serde_json::json!({"file": board}), (1920.0, 1080.0), cx);
                let (source, object) = {
                    let s = self.studio.read(cx);
                    let object = s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().cloned());
                    (object.as_ref().and_then(|l| l.source), object.map(|l| l.id))
                };
                self.select_object(object, cx);
                self.collapsed.borrow_mut().extend(["Source", "Transform"]);
                if let Some(iid) = source {
                    let kinds: &[&str] = if hook.starts_with("fx-key") {
                        &["chroma_key_filter_v2"]
                    } else if hook == "fx-system" {
                        &["studio.bg_replace"]
                    } else if hook == "fx-system-remove" {
                        &["studio.bg_remove"]
                    } else if hook == "fx-bg" {
                        &["studio.bg_blur"]
                    } else if hook == "fx-none" {
                        &[]
                    } else if hook == "fx-shape" {
                        &["studio.light", "studio.beauty"]
                    } else {
                        &["studio.beauty", "studio.bg_blur", "studio.light", "fx.vignette", "color_filter_v2"]
                    };
                    let mut first = None;
                    for kind in kinds {
                        if let Some(d) = lightair_model::catalog::def(kind) {
                            let mut effect = d.create();
                            if hook.starts_with("fx-key") {
                                effect.settings["key_color_type"] = serde_json::json!("custom");
                            }
                            if hook.starts_with("fx-system") {
                                effect.settings["bg_model"] = serde_json::json!(lightair_model::catalog::BG_MODEL_SYSTEM);
                            }
                            first.get_or_insert(effect.id);
                            self.exec(lightair_model::Command::AddSourceEffect { source: iid, effect, index: None }, cx);
                        }
                    }
                    self.props.open_effect = first;
                    if hook == "fx-sheet" {
                        self.open_effect_catalog(super::effects::Owner::Source(iid), super::effects::Page::All, window, cx);
                    }
                }
            }
            Ok(hook @ ("audio-plugin" | "audio-plugins" | "audio-vst3")) => {
                // the first track: Apple's AUDelay added (its editor opens), or the plugins page
                let track = self.studio.read(cx).workspace().tracks.first().map(|t| t.id);
                if let Some(t) = track {
                    self.studio.update(cx, |s, cx| {
                        s.selected_object = None;
                        s.selected_track = Some(t);
                        cx.notify();
                    });
                    let owner = super::effects::Owner::Track(t);
                    if hook == "audio-plugins" {
                        self.open_effect_catalog(owner, super::effects::Page::Plugins, window, cx);
                    } else if let Some(info) = if hook == "audio-vst3" {
                        crate::plugin_scan::vst3().into_iter().find(|p| p.name.contains("Surge"))
                    } else {
                        lightair_host::plugins::scan_audio_units()
                            .into_iter()
                            .find(|p| p.vendor == "Apple" && p.name == "AUDelay")
                    } {
                        self.add_plugin(owner, &info, window, cx);
                    }
                }
            }
            Ok("audio-rename") => {
                // the first track's name, being edited on its strip
                if let Some(t) = self.studio.read(cx).workspace().tracks.first().map(|t| t.id) {
                    self.mixer.update(cx, |m, cx| m.start_rename(lightair_model::MixerStrip::Track(t), window, cx));
                }
            }
            Ok("audio-add") => {
                // the mixer's add menu, open
                self.mixer.update(cx, |m, cx| m.toggle_add_track(window, cx));
            }
            Ok("assets-scene") => {
                // the scene being edited, saved into Assets, and added back as a new scene
                if let Some(scene) = self.studio.read(cx).selected_scene {
                    self.save_scene_asset(scene, cx);
                    if let Some(a) = self.assets(cx).into_iter().find(|a| a.kind == super::assets::AssetKind::Scene) {
                        self.add_scene_asset(&a, cx);
                    }
                }
            }
            Ok("audio-colours") => {
                // the Streaming mixer with coloured strips (Mic red, Desktop blue, Music amber)
                self.use_audio_template(lightair_model::templates::Template::Streaming, cx);
                let tracks: Vec<lightair_model::Id> = self.studio.read(cx).workspace().tracks.iter().map(|t| t.id).collect();
                for (t, c) in tracks.into_iter().zip([0xE5484D, 0x0090FF, 0xFFB224]) {
                    self.exec(
                        lightair_model::Command::SetStripColor { strip: lightair_model::MixerStrip::Track(t), color: Some(c) },
                        cx,
                    );
                }
                self.exec(lightair_model::Command::SetStripColor { strip: lightair_model::MixerStrip::Master, color: Some(0x30A46C) }, cx);
            }
            Ok("console") => {
                // the console open, the first track selected (its pan in the Inspector)
                self.console_open = true;
                let first = self.studio.read(cx).workspace().tracks.first().map(|t| t.id);
                self.studio.update(cx, |s, cx| {
                    s.selected_object = None;
                    s.select_track(first);
                    cx.notify();
                });
            }
            Ok("audio-template") => {
                // the Streaming template (it changes no preferences), the mic selected
                self.use_audio_template(lightair_model::templates::Template::Streaming, cx);
                let first = self.studio.read(cx).workspace().tracks.first().map(|t| t.id);
                self.studio.update(cx, |s, cx| {
                    s.selected_object = None;
                    s.select_track(first);
                    cx.notify();
                });
            }
            Ok("audio-eq") => {
                // an EQ on the master, its card open: the response curve in view
                if let Some(d) = lightair_model::catalog::def("audio.eq") {
                    let mut effect = d.create();
                    effect.settings["b1_on"] = serde_json::json!(true);
                    effect.settings["b5_on"] = serde_json::json!(true);
                    effect.settings["b5_gain"] = serde_json::json!(4.0);
                    effect.settings["b8_on"] = serde_json::json!(true);
                    self.props.open_effect = Some(effect.id);
                    self.exec(
                        lightair_model::Command::AddStripEffect { strip: lightair_model::MixerStrip::Master, effect, index: None },
                        cx,
                    );
                    self.studio.update(cx, |s, cx| {
                        s.selected_object = None;
                        s.select_track(Some(lightair_model::MASTER_ID));
                        cx.notify();
                    });
                }
            }
            Ok(hook @ ("audio-mixer" | "audio-bus")) => {
                // a Guests bus, a Headphones mix, the mic routed to the bus and sent to the mix
                let workspace = self.studio.read(cx).workspace().clone();
                if let Some(t) = workspace.tracks.first().map(|t| (**t).clone()) {
                    let bus = lightair_model::Bus::new("Guests");
                    let mix = lightair_model::AudioMix::new("Headphones");
                    let (bid, _mid) = (bus.id, mix.id);
                    self.exec(lightair_model::Command::AddBus { bus, index: None }, cx);
                    self.exec(lightair_model::Command::AddMix { mix: mix.clone() }, cx);
                    let track = lightair_model::Track {
                        route: lightair_model::Route::Bus(bid),
                        sends: vec![lightair_model::Send { mix: mix.id, level_db: -3.0, pre_fader: true }],
                        pan: -0.3,
                        ..t.clone()
                    };
                    self.exec(lightair_model::Command::UpdateTrack { track }, cx);
                    if let Some(d) = lightair_model::catalog::def("audio.limiter") {
                        self.exec(
                            lightair_model::Command::AddStripEffect {
                                strip: lightair_model::MixerStrip::Master,
                                effect: d.create(),
                                index: None,
                            },
                            cx,
                        );
                    }
                    let sel = if hook == "audio-bus" { bid } else { t.id };
                    self.studio.update(cx, |s, cx| {
                        s.selected_object = None;
                        s.select_track(Some(sel));
                        cx.notify();
                    });
                }
            }
            Ok(hook @ ("audio-track" | "audio-sheet")) => {
                // the first track, its effects open (or the audio catalog over it)
                let track = self.studio.read(cx).workspace().tracks.first().map(|t| (**t).clone());
                if let Some(t) = track {
                    let mut first = None;
                    for kind in ["audio.eq", "audio.compressor"] {
                        if let Some(d) = lightair_model::catalog::def(kind) {
                            let mut effect = d.create();
                            if kind == "audio.eq" {
                                effect.settings["b1_on"] = serde_json::json!(true);
                                effect.settings["b5_on"] = serde_json::json!(true);
                                effect.settings["b5_gain"] = serde_json::json!(3.0);
                            }
                            first.get_or_insert(effect.id);
                            self.exec(lightair_model::Command::AddEffect { track: t.id, effect, index: None }, cx);
                        }
                    }
                    self.props.open_effect = first;
                    self.studio.update(cx, |s, cx| {
                        s.selected_object = None;
                        s.selected_track = Some(t.id);
                        cx.notify();
                    });
                    if hook == "audio-sheet" {
                        self.open_effect_catalog(super::effects::Owner::Track(t.id), super::effects::Page::All, window, cx);
                    }
                }
            }
            Ok("select") => {
                let top = {
                    let s = self.studio.read(cx);
                    s.selected_scene.and_then(|id| s.workspace().scene(id)).and_then(|sc| sc.objects.last().map(|l| l.id))
                };
                self.select_object(top, cx);
            }
            _ => {}
        }
    }
}
