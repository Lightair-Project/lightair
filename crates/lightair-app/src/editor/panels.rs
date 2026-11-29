//! The Editor's panels: each a view of its own, reading the one `EditSession` (the project,
//! what's picked, the playhead, undo, the renderer and the background work). Every panel
//! redraws when the session changes.

use gpui_kit::*;

use super::EditSession;

/// Which part of the session a panel shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pane {
    Media,
    Canvas,
    Inspector,
    Timeline,
}

/// A panel of the Editor.
pub struct EditorPane {
    session: Entity<EditSession>,
    pane: Pane,
}

impl EditorPane {
    pub(crate) fn new(session: Entity<EditSession>, pane: Pane, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        EditorPane { session, pane }
    }
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane;
        self.session.update(cx, |s, cx| match pane {
            Pane::Media => s.media_pane(cx),
            Pane::Canvas => s.canvas_pane(cx),
            Pane::Inspector => s.inspector_pane(window, cx),
            Pane::Timeline => s.timeline_pane(cx),
        })
    }
}

/// The Editor as the window shows it: its panels, and the export panel over them.
pub struct EditorView {
    session: Entity<EditSession>,
    media: Entity<EditorPane>,
    canvas: Entity<EditorPane>,
    inspector: Entity<EditorPane>,
    timeline: Entity<EditorPane>,
}

impl EditorView {
    pub fn new(session: Entity<EditSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let mut pane = |p: Pane| {
            let s = session.clone();
            cx.new(|cx| EditorPane::new(s, p, cx))
        };
        EditorView {
            media: pane(Pane::Media),
            canvas: pane(Pane::Canvas),
            inspector: pane(Pane::Inspector),
            timeline: pane(Pane::Timeline),
            session,
        }
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{h_resizable, resizable_panel, v_resizable};
        // the media, the player and the inspector over the timeline: each edge dragged
        let top = h_resizable("ed-panels")
            .child(resizable_panel().size(px(300.)).size_range(px(220.)..px(560.)).child(self.media.clone()))
            .child(resizable_panel().size_range(px(320.)..Pixels::MAX).child(self.canvas.clone()))
            .child(resizable_panel().size(px(320.)).size_range(px(240.)..px(560.)).child(self.inspector.clone()));
        let overlay = self.session.update(cx, |s, cx| s.overlay(window, cx));
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(
                v_resizable("ed-rows")
                    .child(resizable_panel().size(px(470.)).size_range(px(220.)..Pixels::MAX).child(top))
                    .child(resizable_panel().size_range(px(160.)..Pixels::MAX).child(self.timeline.clone())),
            )
            .children(overlay)
    }
}
