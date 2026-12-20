//! The canvas in a window of its own ("Open in New Window" on its tab, or its tab dragged out
//! of the main window): its preview then shows in a layer under that window, while the main
//! window's dock keeps its place and shows where it went; closing the window brings it back.
//! Every other panel floats in a dock window (shell/dock_windows). ⇧⌘F puts the canvas full screen
//! as a projector of it (shell/projectors).

use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{BasePanelView, DockPlacement, PanelHandle};
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::StudioWindow;
use crate::ui::tok;

/// The window's root: the panel, on the panel's background (window roots draw none: the
/// main window's preview shows through them).
pub(super) struct PanelWindow {
    panel: Arc<dyn BasePanelView>,
    home: Home,
    /// The canvas's window: the layer its preview shows in, under the UI (made on first draw).
    native: Option<crate::native_preview::Shared>,
}

/// Where a panel goes back to: the main window's dock, in the region it came from.
#[derive(Clone)]
struct Home {
    me: WeakEntity<StudioWindow>,
    main: AnyWindowHandle,
    region: DockPlacement,
}

impl Home {
    fn take_back(&self, panel: Arc<dyn BasePanelView>, cx: &mut App) {
        let (me, region) = (self.me.clone(), self.region);
        let _ = self.main.update(cx, |_, window, cx| {
            if let Some(me) = me.upgrade() {
                me.update(cx, |this, cx| this.dock_again(panel, region, window, cx));
            }
        });
    }
}

impl PanelWindow {
    /// Back in the main window's dock; this window closes.
    pub(super) fn back(&mut self, window: &mut Window, cx: &mut App) {
        self.home.take_back(self.panel.clone(), cx);
        window.remove_window();
    }
}

impl Render for PanelWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // its header, as in the dock: its title, what it shows beside it, its buttons
        let handle = PanelHandle::of(&self.panel);
        let title = handle.map(|h| h.title(window, cx));
        let suffix = handle.and_then(|h| h.title_suffix(window, cx));
        let buttons = handle.and_then(|h| h.toolbar_buttons(window, cx)).unwrap_or_default();
        // the canvas: its preview's layer under the UI, which shows through where nothing's drawn
        let under = self.native.as_ref().is_some_and(|shared| {
            let mut n = shared.borrow_mut();
            if n.is_none() {
                *n = crate::native_preview::NativePreview::attach(window, tok::bg_panel(), tok::bg_canvas_well());
                // made: the previews move to it now (the main window, covered, may not draw),
                // and the canvas redraws
                if n.is_some() {
                    let me = self.home.me.clone();
                    cx.defer(move |cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |s, cx| {
                                s.hand_previews();
                                cx.notify();
                            });
                        }
                    });
                }
            }
            if let Some(n) = n.as_mut() {
                n.restyle(tok::bg_panel(), tok::bg_canvas_well());
            }
            n.is_some()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(!under, |d| d.bg(tok::bg_panel()))
            .text_color(tok::text())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .h(px(36.))
                    .px_3()
                    .border_b_1()
                    .border_color(tok::border())
                    .children(title)
                    .child(div().flex_1())
                    .children(suffix)
                    .children(buttons.into_iter().map(|b| b.xsmall().ghost()))
                    .child(
                        Button::new("panel-window-back")
                            .icon(crate::ui::icon("arrow-down-left"))
                            .xsmall()
                            .ghost()
                            .tooltip("Back to the main window")
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().relative().child(div().absolute().size_full().child(self.panel.view())))
    }
}

/// Whether a panel can have a window of its own (every one: the canvas's preview moves to
/// a layer under its window).
pub(super) fn can_pop_out(_: &str) -> bool {
    true
}

impl StudioWindow {
    /// The docked panel called `name` (`BasePanel::panel_name`), if it's in the dock.
    pub(super) fn docked_panel(&self, name: &str, cx: &App) -> Option<Arc<dyn BasePanelView>> {
        let area = self.dock.as_ref()?.read(cx);
        [DockPlacement::Center, DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom]
            .into_iter()
            .filter_map(|p| area.layout(p))
            .flat_map(|tree| tree.panels().collect::<Vec<_>>())
            .filter_map(|id| area.panel(id).cloned())
            .find(|panel| panel.panel_name(cx) == name)
    }

    /// Moves `panel` out of the dock into a window of its own: a floating dock window
    /// (shell/dock_windows), or for the canvas, a window showing it while the dock keeps its
    /// place.
    pub(super) fn pop_out(&mut self, panel: Arc<dyn BasePanelView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dock) = self.dock.clone() else { return };
        let id = panel.panel_id(cx);
        let name = panel.panel_name(cx);
        if name != "canvas" {
            self.float_panel(id, None, cx);
            return;
        }
        let Some(region) = dock.read(cx).region_of_panel(id) else { return };
        if !can_pop_out(name) || self.canvas_window(cx).is_some() {
            return;
        }
        // (the canvas stays in the dock, which shows where it went, `canvas_away`; its window
        // gets a canvas panel of its own)
        let panel = self.new_canvas_panel(cx);
        let id = panel.panel_id(cx);
        self.own_window(name, true, cx);
        let main = window.window_handle();
        let me = cx.entity().downgrade();
        // beside the main window, the size of a side panel (the canvas: as big as it was)
        let at = window.bounds();
        let canvas = name == "canvas";
        let size = if canvas {
            size((at.size.width * 0.6).max(px(640.)), (at.size.height * 0.7).max(px(400.)))
        } else {
            size(px(380.), at.size.height.min(px(760.)))
        };
        let origin = point(at.right() - size.width - px(40.), at.top() + px(80.));
        // (a layer slot of the window's own: see `canvas_home`)
        if canvas {
            self.canvas_native = Default::default();
        }
        let native = (canvas && crate::native_preview::on()).then(|| self.canvas_native.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
            // the canvas's preview is drawn under its UI, showing where the UI leaves room
            window_background: if native.is_some() { WindowBackgroundAppearance::Transparent } else { WindowBackgroundAppearance::Opaque },
            titlebar: Some(TitlebarOptions { title: Some(format!("{} · Lightair", super::dock_windows::title(name)).into()), ..Default::default() }),
            window_min_size: Some(gpui_kit::size(px(240.), px(200.))),
            ..Default::default()
        };
        // Opened once this update is over: a new window draws at once, and a panel drawn
        // through this window's view (the Inspector) can't while it's being updated.
        let home = Home { me: me.clone(), main, region };
        cx.defer(move |cx| {
            let back = panel.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                // closing it docks the panel again, where it was
                let (closing, docked) = (home.clone(), panel.clone());
                window.on_window_should_close(cx, move |_, cx| {
                    closing.take_back(docked.clone(), cx);
                    true
                });
                cx.new(|_| PanelWindow { panel, home, native })
            });
            let _ = main.update(cx, |_, window, cx| {
                let Some(me) = me.upgrade() else { return };
                me.update(cx, |this, cx| match opened {
                    Ok((handle, view)) => this.panel_windows.push((id, handle, view)),
                    // no window: it goes back where it was
                    Err(e) => {
                        tracing::warn!(%e, "panel window");
                        this.dock_again(back, region, window, cx);
                    }
                })
            });
        });
    }

    /// Every panel in a window of its own back in the dock (a test hook's).
    pub(super) fn all_back(this: WeakEntity<Self>, cx: &mut AsyncWindowContext) {
        let Ok(windows) = this.update(cx, |this, _| this.panel_windows.clone()) else { return };
        for (_, handle, view) in windows {
            let _ = handle.update(cx, |_, window, cx| view.update(cx, |w, cx| w.back(window, cx)));
        }
        let _ = this.update_in(cx, |this, window, cx| this.switch_mode(super::modes::Preset::Edit.name(), window, cx));
    }

    /// What a panel does differently in a window of its own: the mixer's meters.
    fn own_window(&mut self, name: &str, own: bool, cx: &mut Context<Self>) {
        if name == "mixer" {
            self.mixer_dock.update(cx, |m, cx| m.set_own_window(own, cx));
        }
        if name == "canvas" {
            if own {
                self.canvas_out = true;
            } else {
                self.canvas_home();
            }
            cx.notify();
        }
    }

    /// Puts a panel whose window closed back in the dock, in `region`.
    fn dock_again(&mut self, panel: Arc<dyn BasePanelView>, region: DockPlacement, window: &mut Window, cx: &mut Context<Self>) {
        let id = panel.panel_id(cx);
        self.panel_windows.retain(|(p, ..)| *p != id);
        self.own_window(panel.panel_name(cx), false, cx);
        // the canvas never left the dock (its window had a panel of its own)
        if panel.panel_name(cx) == "canvas" {
            return;
        }
        let Some(dock) = self.dock.clone() else { return };
        dock.update(cx, |area, cx| {
            area.add_panel_view(panel, region, None, window, cx);
            if region != DockPlacement::Center && !area.is_dock_open(region) {
                area.toggle_dock(region, window, cx);
            }
            area.select_panel(id, window, cx);
        });
    }

    /// The canvas's own window, if it has one: its handle and view.
    fn canvas_window(&self, cx: &App) -> Option<(AnyWindowHandle, Entity<PanelWindow>)> {
        self.panel_windows.iter().find(|(_, _, v)| v.read(cx).panel.panel_name(cx) == "canvas").map(|(_, h, v)| (*h, v.clone()))
    }

    /// The canvas full screen on this window's display (only its picture, on black): a projector
    /// of it (shell/projectors), or, when that display already shows one, that projector closed.
    /// In the projector, Esc or ⇧⌘F closes it too.
    pub(super) fn toggle_canvas_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let canvas = self.current_canvas(self.studio.read(cx).workspace()).id;
        let display = window.display(cx).map(|d| d.id());
        let what = super::projectors::What::Canvas(canvas);
        match super::projectors::full_on(what, display, cx) {
            Some(id) => super::projectors::close(id, cx),
            None => {
                // floating panels would float over it: away until it closes (`projectors::changed`)
                self.stash_floating(cx);
                super::projectors::open(what, display, cx);
            }
        }
    }

    /// Where the canvas is while it's in a window of its own.
    pub(super) fn canvas_away(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, title, hint) =
            ("app-window", "The canvas is in its own window", "Close that window, or bring it back here.");
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .bg(tok::bg_canvas_well())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(48.))
                    .rounded(px(12.))
                    .bg(tok::bg_raised())
                    .child(crate::ui::icon(icon).size(px(22.)).text_color(tok::text_secondary())),
            )
            .child(div().max_w_full().text_center().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .max_w_full()
                    .text_center()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child(crate::ui::keys_label(hint).into_owned()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("canvas-show-window").label("Show it").small().outline().on_click(cx.listener(|this, _, _, cx| {
                        if let Some((handle, _)) = this.canvas_window(cx) {
                            let _ = handle.update(cx, |_, w, _| w.activate_window());
                        }
                    })))
                    .child(Button::new("canvas-bring-back").label("Bring it back").small().primary().on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some((handle, view)) = this.canvas_window(cx) {
                                cx.defer(move |cx| {
                                    let _ = handle.update(cx, |_, w, cx| view.update(cx, |v, cx| v.back(w, cx)));
                                });
                            }
                        },
                    ))),
            )
    }
}
