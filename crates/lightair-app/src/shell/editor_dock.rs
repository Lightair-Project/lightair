//! The Editor's dock (docs/plans/editor-parity.md, phase A; docs/editor-ui.md): a dock per
//! place. The Editor's panels (editor/panels) sit in a dock area of their own, built on Live's
//! machinery: tabbed, split, closed, floated in windows of their own (shell/dock_windows),
//! listed in the Window menu while the Editor shows, and arranged as they were last time on
//! these displays (shell/modes). Its layouts: **Edit** (media and looks, the source and the
//! canvas, the inspector and history over a full-width timeline), **Audio** (the timeline beside a small
//! canvas, the mixer below) and **Canvas and timeline**.
//!
//! Everything sits in the area's centre, not its side docks: the timeline needs the window's
//! whole width, and a side dock's bottom region only spans the centre.
//!
//! The canvas never leaves the dock; "In a window of its own" (or Canvas on Another Display)
//! opens a window with a canvas of its own while the dock's shows where it went.

use std::sync::Arc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{
    BasePanelView, DockArea, DockLayout, DockPlacement, DockSkin, InsertTarget, panel_handle,
};
use gpui_kit::*;

use super::{Place, StudioWindow};
use crate::editor::{EditSession, EditorPane, Pane};
use crate::ui::tok;

/// The Editor's dock area and its panels (kept so a layout can be built again around them).
pub(super) struct EditorDock {
    pub area: Entity<DockArea>,
    panes: Vec<(Pane, Entity<EditorPane>)>,
}

impl EditorDock {
    fn pane(&self, pane: Pane) -> Arc<dyn BasePanelView> {
        let entity = self.panes.iter().find(|(p, _)| *p == pane).map(|(_, e)| e.clone()).expect("every pane is made");
        panel_handle(entity)
    }

    /// The panel called `name` (`BasePanel::panel_name`).
    pub(super) fn by_name(&self, name: &str) -> Option<Arc<dyn BasePanelView>> {
        Pane::by_name(name).map(|p| self.pane(p))
    }

    /// Registers each panel under its name, so a saved layout loads onto these very panels.
    fn register(&self, cx: &mut App) {
        for (pane, entity) in &self.panes {
            let e = entity.clone();
            gpui_kit::component::dock::register_panel(cx, pane.name(), move |_, _, _| panel_handle(e.clone()));
        }
    }
}

/// The Editor's layouts, in the order ⌥⌘1–3 pick them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum EditorLayout {
    Edit,
    Audio,
    CanvasAndTimeline,
}

impl EditorLayout {
    pub const ALL: [EditorLayout; 3] = [EditorLayout::Edit, EditorLayout::Audio, EditorLayout::CanvasAndTimeline];

    pub fn name(self) -> &'static str {
        match self {
            EditorLayout::Edit => "Edit",
            EditorLayout::Audio => "Audio",
            EditorLayout::CanvasAndTimeline => "Canvas and timeline",
        }
    }

    pub fn by_name(name: &str) -> Option<EditorLayout> {
        EditorLayout::ALL.into_iter().find(|l| l.name() == name)
    }
}

/// The Editor's panels, grouped as the Window menu lists them: name, title, and (unused here:
/// they all sit in the centre) the region.
pub(super) const EDITOR_PANELS: &[&[(&str, &str, DockPlacement)]] = &[
    &[
        ("editor-media", "Media", DockPlacement::Center),
        ("editor-text", "Text", DockPlacement::Center),
        ("editor-blocks", "Blocks", DockPlacement::Center),
        ("editor-highlights", "Highlights", DockPlacement::Center),
        ("editor-transcript", "Transcript", DockPlacement::Center),
        ("editor-looks", "Effects", DockPlacement::Center),
        ("editor-transitions", "Transitions", DockPlacement::Center),
        ("editor-source", "Source", DockPlacement::Center),
        ("editor-canvas", "Canvas", DockPlacement::Center),
        ("editor-inspector", "Inspector", DockPlacement::Center),
        ("editor-variables", "Variables", DockPlacement::Center),
        ("editor-scopes", "Scopes", DockPlacement::Center),
        ("editor-timeline", "Timeline", DockPlacement::Center),
    ],
    &[
        ("editor-mixer", "Mixer", DockPlacement::Center),
        ("editor-captions", "Captions", DockPlacement::Center),
    ],
    &[
        ("editor-markers", "Markers", DockPlacement::Center),
        ("editor-history", "History", DockPlacement::Center),
        ("editor-exports", "Exports", DockPlacement::Center),
        ("editor-angles", "Angles", DockPlacement::Center),
    ],
];

/// The panels a panel is tabbed with when it comes back to the dock, nearest first.
fn siblings(pane: Pane) -> &'static [Pane] {
    match pane {
        Pane::Media | Pane::Text | Pane::Blocks | Pane::Looks | Pane::Transitions | Pane::Highlights | Pane::Transcript => {
            &[Pane::Media, Pane::Text, Pane::Blocks, Pane::Transitions, Pane::Looks, Pane::Highlights, Pane::Transcript]
        }
        Pane::Canvas => &[Pane::Canvas],
        // its own group, else with the media it opens (never a tab over the canvas)
        Pane::Source => &[Pane::Source, Pane::Media, Pane::Text, Pane::Blocks, Pane::Looks],
        Pane::Inspector | Pane::Variables | Pane::History | Pane::Scopes => {
            &[Pane::Inspector, Pane::Variables, Pane::History, Pane::Scopes, Pane::Mixer]
        }
        Pane::Mixer => &[Pane::Mixer, Pane::Timeline, Pane::Inspector],
        // a multicam's angles: beside the inspector, by the player
        Pane::Angles => &[Pane::Inspector, Pane::History],
        _ => &[Pane::Timeline, Pane::Markers, Pane::Mixer],
    }
}

/// Puts `view` back in the Editor's dock, as a tab beside the panels it belongs with (or in
/// the first group there is).
pub(super) fn dock_home(
    area: &mut DockArea,
    view: Arc<dyn BasePanelView>,
    window: &mut Window,
    cx: &mut Context<DockArea>,
) {
    let id = view.panel_id(cx);
    let pane = Pane::by_name(view.panel_name(cx));
    let group = pane.into_iter().flat_map(|p| siblings(p).iter()).find_map(|s| {
        let tree = area.layout(DockPlacement::Center)?;
        let held = area.panel_views().into_iter().find(|v| v.panel_name(cx) == s.name())?;
        tree.find_panel_node(held.panel_id(cx))
    });
    let placed = group.is_some_and(|node| {
        area.insert_panel_view_at(view.clone(), InsertTarget::Tabs { node, ix: None, activate: true }, window, cx)
    });
    if !placed {
        area.add_panel_view(view, DockPlacement::Center, None, window, cx);
    }
    area.select_panel(id, window, cx);
}

/// Arranges the panels as a layout has them. Panels a layout leaves out are listed, unchecked,
/// in the Window menu.
fn populate(
    dock: &EditorDock,
    layout: EditorLayout,
    area: &mut DockArea,
    window: &mut Window,
    cx: &mut Context<DockArea>,
) {
    let tabs = |panes: &[Pane], cx: &App| panes.iter().fold(DockLayout::tabs(), |t, p| t.panel_view(dock.pane(*p), cx));
    let center = match layout {
        EditorLayout::Edit => DockLayout::v_split()
            .child(
                DockLayout::h_split()
                    .child(tabs(&[Pane::Media, Pane::Text, Pane::Blocks, Pane::Transitions, Pane::Looks, Pane::Highlights, Pane::Transcript], cx), Some(px(300.)))
                    .child(tabs(&[Pane::Source], cx), Some(px(420.)))
                    .child(tabs(&[Pane::Canvas], cx), None)
                    .child(tabs(&[Pane::Inspector, Pane::Variables, Pane::Scopes, Pane::History], cx), Some(px(330.))),
                None,
            )
            .child(tabs(&[Pane::Timeline, Pane::Mixer, Pane::Markers], cx), Some(px(400.))),
        EditorLayout::Audio => DockLayout::v_split()
            .child(
                DockLayout::h_split()
                    .child(tabs(&[Pane::Timeline, Pane::Transcript, Pane::Markers], cx), None)
                    .child(tabs(&[Pane::Canvas], cx), Some(px(480.))),
                None,
            )
            .child(tabs(&[Pane::Mixer, Pane::Inspector], cx), Some(px(420.))),
        EditorLayout::CanvasAndTimeline => DockLayout::v_split()
            .child(tabs(&[Pane::Canvas], cx), None)
            .child(tabs(&[Pane::Timeline], cx), Some(px(340.))),
    };
    for placement in [DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom] {
        area.remove_dock(placement, window, cx);
    }
    area.set_center(center, window, cx);
}

/// The window holding the canvas on its own: its header and the canvas.
pub(super) struct EditorCanvasWindow {
    pane: Entity<EditorPane>,
    session: Entity<EditSession>,
}

impl Render for EditorCanvasWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(tok::bg_panel())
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
                    .child(crate::ui::panel_title("monitor", "Canvas"))
                    .child(div().flex_1())
                    .child(
                        Button::new("ed-canvas-back")
                            .icon(crate::ui::icon("arrow-down-left"))
                            .xsmall()
                            .ghost()
                            .tooltip("Back to the main window")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.session.update(cx, |s, cx| {
                                    s.canvas_away = false;
                                    cx.notify();
                                });
                                window.remove_window();
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.pane.clone()))
    }
}

impl StudioWindow {
    /// Builds the Editor's dock the first time the Editor shows (its panels need the window),
    /// arranged as it was last time on these displays.
    pub(super) fn ensure_editor_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_dock.is_some() || self.place != Place::Editor {
            return;
        }
        let session = self.editor.clone();
        let panes: Vec<(Pane, Entity<EditorPane>)> = Pane::ALL
            .into_iter()
            .map(|p| {
                let s = session.clone();
                (p, cx.new(|cx| EditorPane::new(s, p, false, cx)))
            })
            .collect();
        let (area, skin) = DockSkin::dock_area("lightair-editor", Some(1), window, cx);
        Self::dress_area(&skin, cx.entity().downgrade(), cx);
        let dock = EditorDock { area: area.clone(), panes };
        dock.register(cx);
        area.update(cx, |a, cx| populate(&dock, EditorLayout::Edit, a, window, cx));
        self.editor_view.update(cx, |v, cx| v.set_dock(area.clone().into(), cx));
        self.editor_dock = Some(dock);
        let shows = cx.entity().downgrade();
        session.update(cx, |s, _| {
            // the Editor brings one of its panels forward (the Blocks panel for Add Block…)
            s.set_show_pane(std::rc::Rc::new(move |name, cx| {
                let _ = shows.update(cx, |this, cx| this.show_panel(name, cx));
            }));
        });
        if super::editor_layouts_kept() {
            let restored = self.last_arrangement(cx).is_some_and(|last| self.apply_arrangement(last, window, cx));
            if !restored {
                let layout = EditorLayout::by_name(&self.current_mode(cx)).unwrap_or(EditorLayout::Edit);
                self.apply_editor_layout(layout, window, cx);
            }
        }
        self.watch_area(&area, cx);
        self.refresh_window_menu(cx);
    }

    /// One of the Editor's layouts: its dock only, every floating window closed.
    pub(super) fn apply_editor_layout(&mut self, layout: EditorLayout, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dock) = self.editor_dock.as_ref() else { return };
        let area = dock.area.clone();
        self.close_dock_windows(cx);
        let dock = self.editor_dock.as_ref().expect("checked");
        area.update(cx, |a, cx| populate(dock, layout, a, window, cx));
        self.after_move(cx);
    }

    /// The canvas in a window of its own: on `display` (full screen), or beside the main window.
    pub(super) fn editor_canvas_out(&mut self, display: Option<DisplayId>, cx: &mut Context<Self>) {
        if self.editor.read(cx).canvas_away {
            if let Some(handle) = self.editor_canvas_window {
                let _ = handle.update(cx, |_, w, _| w.activate_window());
            }
            return;
        }
        let session = self.editor.clone();
        let at = self.main_bounds;
        let bounds = match display.and_then(|id| cx.displays().into_iter().find(|d| d.id() == id)) {
            Some(d) => d.bounds(),
            None => {
                let size = size((at.size.width * 0.6).max(px(640.)), (at.size.height * 0.7).max(px(400.)));
                Bounds::new(point(at.right() - size.width - px(40.), at.top() + px(80.)), size)
            }
        };
        let full = display.is_some();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Canvas · Lightair".into()), ..Default::default() }),
            window_min_size: Some(size(px(320.), px(220.))),
            display_id: display,
            focus: !super::hooked(),
            ..Default::default()
        };
        let me = cx.entity().downgrade();
        cx.defer(move |cx| {
            let s = session.clone();
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                // closing it brings the canvas back to the dock
                let closing = s.clone();
                window.on_window_should_close(cx, move |_, cx| {
                    closing.update(cx, |s, cx| {
                        s.canvas_away = false;
                        cx.notify();
                    });
                    true
                });
                if full {
                    window.toggle_fullscreen();
                }
                let pane = cx.new(|cx| EditorPane::new(s.clone(), Pane::Canvas, true, cx));
                cx.new(|_| EditorCanvasWindow { pane, session: s })
            });
            match opened {
                Ok((handle, _)) => {
                    session.update(cx, |s, cx| {
                        s.canvas_away = true;
                        cx.notify();
                    });
                    let _ = me.update(cx, |this, _| this.editor_canvas_window = Some(handle));
                }
                Err(e) => tracing::warn!(%e, "the Editor's canvas window"),
            }
        });
    }

    /// Window › Canvas on Another Display: full screen on a display the main window isn't on
    /// (in a window of its own when there's no other).
    pub(super) fn editor_canvas_elsewhere(&mut self, cx: &mut Context<Self>) {
        let other = cx.displays().into_iter().map(|d| d.id()).find(|id| Some(u64::from(*id)) != self.main_display);
        self.editor_canvas_out(other, cx);
    }
}
