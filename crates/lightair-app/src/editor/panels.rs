//! The Editor's panels: each a view of its own, reading the one `EditSession` (the project,
//! what's picked, the playhead, undo, the renderer and the background work), and each a dock
//! panel, so it can be tabbed, split, closed, or put in a window of its own (shell/editor_dock).
//! Every panel redraws when the session changes; what moves without the project changing (a
//! `Tick`: frames and meters while playing, the timeline zoomed or scrolled, a look's card playing) reaches only
//! the panels that show it.

use gpui_kit::component::button::Button;
use gpui_kit::component::dock::{BasePanel, Panel, PanelEvent};
use gpui_kit::*;

use super::EditSession;
use crate::ui;

/// Which part of the session a panel shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Media,
    /// Text to add (its styles).
    Text,
    /// Effects: what changes a clip's picture (the colour looks and effects, frames,
    /// transitions). Its saved name stays "editor-looks".
    Looks,
    Canvas,
    /// The source viewer: a medium opened from Media (or by match frame), its marks, its
    /// transport (editor/source).
    Source,
    Inspector,
    History,
    Timeline,
    Mixer,
    Markers,
    Captions,
    Exports,
    Angles,
    /// The project's variables (editor/variables_panel).
    Variables,
    /// The compositions Lightair ships (editor/blocks_panel).
    Blocks,
    /// The viewer's picture measured: waveform, parade, vectorscope, histogram (editor/scopes).
    Scopes,
    /// The moments worth keeping in a stream recording (editor/highlights).
    Highlights,
    /// The whole timeline's speech as text (editor/transcript_panel).
    Transcript,
    /// Every transition, by kind (editor/trans_ui).
    Transitions,
}

impl Pane {
    pub const ALL: [Pane; 19] = [
        Pane::Media,
        Pane::Text,
        Pane::Looks,
        Pane::Canvas,
        Pane::Source,
        Pane::Inspector,
        Pane::History,
        Pane::Timeline,
        Pane::Mixer,
        Pane::Markers,
        Pane::Captions,
        Pane::Exports,
        Pane::Angles,
        Pane::Variables,
        Pane::Blocks,
        Pane::Scopes,
        Pane::Highlights,
        Pane::Transcript,
        Pane::Transitions,
    ];

    /// Its name in saved layouts (`BasePanel::panel_name`): apart from Live's panels.
    pub fn name(self) -> &'static str {
        match self {
            Pane::Media => "editor-media",
            Pane::Text => "editor-text",
            Pane::Looks => "editor-looks",
            Pane::Canvas => "editor-canvas",
            Pane::Source => "editor-source",
            Pane::Inspector => "editor-inspector",
            Pane::History => "editor-history",
            Pane::Timeline => "editor-timeline",
            Pane::Mixer => "editor-mixer",
            Pane::Markers => "editor-markers",
            Pane::Captions => "editor-captions",
            Pane::Exports => "editor-exports",
            Pane::Angles => "editor-angles",
            Pane::Variables => "editor-variables",
            Pane::Blocks => "editor-blocks",
            Pane::Scopes => "editor-scopes",
            Pane::Highlights => "editor-highlights",
            Pane::Transcript => "editor-transcript",
            Pane::Transitions => "editor-transitions",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Pane::Media => "Media",
            Pane::Text => "Text",
            Pane::Looks => "Frames",
            Pane::Canvas => "Canvas",
            Pane::Source => "Source",
            Pane::Inspector => "Inspector",
            Pane::History => "History",
            Pane::Timeline => "Timeline",
            Pane::Mixer => "Mixer",
            Pane::Markers => "Markers",
            Pane::Captions => "Captions",
            Pane::Exports => "Exports",
            Pane::Angles => "Angles",
            Pane::Variables => "Variables",
            Pane::Blocks => "Blocks",
            Pane::Scopes => "Scopes",
            Pane::Highlights => "Highlights",
            Pane::Transcript => "Transcript",
            Pane::Transitions => "Transitions",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Pane::Media => "film",
            Pane::Text => "type",
            Pane::Looks => "frame",
            Pane::Canvas => "monitor",
            Pane::Source => "clapperboard",
            Pane::Inspector => "sliders-horizontal",
            Pane::History => "rotate-ccw",
            Pane::Timeline => "chart-gantt",
            Pane::Mixer => "sliders-vertical",
            Pane::Markers => "flag",
            Pane::Captions => "captions",
            Pane::Exports => "upload",
            Pane::Angles => "layout-grid",
            Pane::Variables => "braces",
            Pane::Blocks => "blocks",
            Pane::Scopes => "activity",
            Pane::Highlights => "star",
            Pane::Transcript => "file-text",
            Pane::Transitions => "blend",
        }
    }

    pub fn by_name(name: &str) -> Option<Pane> {
        Pane::ALL.into_iter().find(|p| p.name() == name)
    }

    /// Whether it shows what `tick` moved.
    fn shows(self, tick: Tick) -> bool {
        match tick {
            // the frame, the playhead (keys and values at it, the word, marker and angle there),
            // the meters
            Tick::Play => matches!(
                self,
                Pane::Canvas
                    | Pane::Source
                    | Pane::Timeline
                    | Pane::Mixer
                    | Pane::Inspector
                    | Pane::Transcript
                    | Pane::Markers
                    | Pane::Angles
                    | Pane::Scopes
            ),
            Tick::Picture => self == Pane::Canvas,
            Tick::Timeline => self == Pane::Timeline,
            // the looks' grids, and the inspector's Animation
            Tick::Cards => matches!(self, Pane::Looks | Pane::Inspector | Pane::Transitions),
            Tick::Highlights => self == Pane::Highlights,
        }
    }
}

/// What moved without the project changing: only the panels that show it draw again (a
/// `cx.notify()` on the session draws them all).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tick {
    /// A frame for the player, the meters, or the playhead dragged.
    Play,
    /// A frame for the player between those.
    Picture,
    /// The timeline alone: zoomed, scrolled, the preview axis's moment under the pointer.
    Timeline,
    /// A look's card playing under the pointer.
    Cards,
    /// The Highlights panel's reading, its stills, a trim dragged.
    Highlights,
}

impl EventEmitter<Tick> for EditSession {}

/// A panel of the Editor.
pub struct EditorPane {
    session: Entity<EditSession>,
    pane: Pane,
    /// The canvas in a window of its own (the dock's canvas then shows where it went).
    own_window: bool,
    focus: FocusHandle,
    /// The Transcript panel: the word it marks as playing (it draws again on a tick only when that
    /// changes).
    word: Option<usize>,
}

impl EditorPane {
    pub fn new(session: Entity<EditSession>, pane: Pane, own_window: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |this: &mut Self, session, cx| {
            // (the Transcript pane draws the playing word: what it drew now is the one it compares)
            if this.pane == Pane::Transcript {
                this.word = session.read(cx).transcript_now();
            }
            cx.notify();
        })
        .detach();
        // (whether the speech model, or voice isolation's, is there is a slow answer: crate::slow)
        if matches!(pane, Pane::Captions | Pane::Transcript | Pane::Inspector) {
            crate::slow::watch(cx);
        }
        cx.subscribe(&session, |this: &mut Self, session, tick: &Tick, cx| {
            if !this.pane.shows(*tick) {
                return;
            }
            let s = session.read(cx);
            match this.pane {
                Pane::Canvas if !this.own_window && s.canvas_away => {}
                Pane::Transcript => {
                    let word = s.transcript_now();
                    if word != this.word {
                        this.word = word;
                        cx.notify();
                    }
                }
                _ => cx.notify(),
            }
        })
        .detach();
        EditorPane { session, pane, own_window, focus: cx.focus_handle(), word: None }
    }
}

impl Render for EditorPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pane, own_window) = (self.pane, self.own_window);
        self.session.update(cx, |s, cx| match pane {
            Pane::Canvas if s.canvas_away && !own_window => s.canvas_away_pane(cx),
            Pane::Media => s.media_pane(window, cx),
            Pane::Text => s.text_pane(window, cx),
            Pane::Looks => s.looks_pane(window, cx),
            Pane::Canvas => s.canvas_pane(cx),
            Pane::Source => s.source_pane(cx),
            Pane::Inspector => s.inspector_pane(window, cx),
            Pane::History => s.history_pane(cx),
            Pane::Timeline => s.timeline_pane(cx),
            Pane::Mixer => s.mixer_pane(cx),
            Pane::Markers => s.markers_pane(window, cx),
            Pane::Captions => s.captions_pane(cx),
            Pane::Exports => s.exports_pane(cx),
            Pane::Angles => s.angles_pane(cx),
            Pane::Variables => s.variables_pane(window, cx),
            Pane::Blocks => s.blocks_pane(window, cx),
            Pane::Scopes => s.scopes_pane(cx),
            Pane::Highlights => s.highlights_pane(window, cx),
            Pane::Transcript => s.transcript_pane(window, cx),
            Pane::Transitions => s.transitions_pane(window, cx),
        })
    }
}

impl BasePanel for EditorPane {
    fn panel_name(&self) -> &'static str {
        self.pane.name()
    }

    /// The Scopes panel measures only while it's the tab shown; the Source panel's being shown
    /// shows the track headers' patching and targeting.
    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        match self.pane {
            Pane::Scopes => self.session.update(cx, |s, cx| s.scopes_active(active, cx)),
            Pane::Source => self.session.update(cx, |s, cx| s.source_shown(active, cx)),
            _ => {}
        }
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        match self.pane {
            Pane::Scopes => self.session.update(cx, |s, cx| s.scopes_active(false, cx)),
            Pane::Source => self.session.update(cx, |s, cx| s.source_shown(false, cx)),
            _ => {}
        }
    }
}

impl Panel for EditorPane {
    /// None: tabs show `title` (icon and name).
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = ui::panel_title(self.pane.icon(), self.pane.title());
        // the timeline names the canvas it shows ("Timeline · Landscape"), the source the medium
        // open in it ("Source · interview.mov")
        let canvas = match self.pane {
            Pane::Timeline => self.session.read(cx).canvas_name(),
            Pane::Source => self.session.read(cx).source_name(),
            _ => None,
        };
        div().flex().items_center().gap_1().min_w_0().child(div().flex_none().child(title)).children(canvas.map(|c| {
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(crate::ui::tok::text_tertiary())
                .child(format!("· {c}"))
        }))
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn toolbar_buttons(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Button>> {
        let session = self.session.downgrade();
        self.session.update(cx, |s, cx| s.pane_buttons(self.pane, session, cx))
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    /// Windows: the canvas while its frames are presented under the window's UI: they show through
    /// where it paints nothing, so the panel's own background would cover them.
    fn transparent(&self, cx: &App) -> bool {
        self.pane == Pane::Canvas && !self.own_window && self.session.read(cx).presented_under()
    }
}

impl EventEmitter<PanelEvent> for EditorPane {}

impl Focusable for EditorPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The Editor as the window shows it: its dock (shell/editor_dock), and the export panel over
/// it.
pub struct EditorView {
    session: Entity<EditSession>,
    dock: Option<AnyView>,
}

impl EditorView {
    pub fn new(session: Entity<EditSession>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        // the export panel's range may start at the playhead
        cx.subscribe(&session, |_, session, tick: &Tick, cx| {
            if *tick == Tick::Play && session.read(cx).export_panel.is_some() {
                cx.notify();
            }
        })
        .detach();
        EditorView { session, dock: None }
    }

    /// The dock the panels are arranged in.
    pub fn set_dock(&mut self, dock: AnyView, cx: &mut Context<Self>) {
        self.dock = Some(dock);
        cx.notify();
    }
}

impl Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = self.session.update(cx, |s, cx| s.overlay(window, cx));
        div().relative().flex().flex_col().size_full().children(self.dock.clone()).children(overlay)
    }
}
