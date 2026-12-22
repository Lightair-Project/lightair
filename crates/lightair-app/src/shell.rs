//! The studio window (docs/05-interface-shell.md): title bar, Objects + Scenes, Canvas, Mixer,
//! Outputs + Inspector, status bar. Every edit goes through `Studio::execute`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{
    Command, Direction, Canvas, Id, Source, Object, Layout, Workspace, Scene, TransitionKind, TransitionSettings,
};
use lightair_preview::Preview;
use serde_json::json;

pub(crate) mod app_menu;
mod add_object;
mod agent_guard;
mod control;
pub(crate) mod api_mixer;
mod api_more;
mod api_studio;
mod api_packages;
mod avatar_props;
mod avatar_sheets;
mod check_driver;
mod cohost;
mod editor_sync;
mod file_drop;
mod nested_scene;
mod network_stream;
mod phone_camera;
mod phones;
mod remote;
mod screen_pick;
mod assets;
mod docking;
mod dock_windows;
mod editor_dock;
mod api_editor;
mod effects;
mod golive;
pub mod quit_sheet;
mod cant_read;
mod hierarchy;
mod inspector;
mod object_props;
pub(crate) use object_props::PALETTE;
mod canvas_text;
mod colour_field;
mod connections;
mod crash_note;
mod safe_mode_button;
mod console_panel;
mod canvas_sheet;
pub(crate) mod guests;
mod storage_readout;
mod plugin_activity_ui;
mod plugin_panels;

/// The install screen's title and text for a prepared package (development checks).
pub(crate) fn install_screen_text(p: &crate::packages::Prepared) -> (String, String) {
    packages::catalog_ui::install_screen(p)
}
mod panel_window;
mod projectors;
mod vcam_panel;
mod privacy;
mod studio_mode;
mod scopes_panel;
mod live_api;
mod package_export;
pub(crate) mod packages;
mod widget_props;
mod menus;
mod modes;
pub(crate) mod mixer_props;
mod palette;
mod screen_zoom_pointer;
mod settings;
pub(crate) use settings::canvas_fps_label;
mod onboarding;
mod voices_page;
mod source;

use crate::geometry::{self as geo, CORNERS, Corner};
use crate::mixer::{MixerDock, MixerPanel};
use crate::outputs_panel::{OutputsPanel, elapsed};
use crate::rows::{DraggedRow, Renaming, RowTarget};
use crate::safe_areas::{self, Profile};
use crate::studio::Studio;
use crate::ui::{self, tok};
use lightair_host::outputs::{OutputState, runtime};
use std::time::Instant;
use crate::ui::ScrollY;

actions!(
    lightair,
    [
        Undo,
        Redo,
        DeleteSelection,
        NudgeLeft,
        NudgeRight,
        NudgeUp,
        NudgeDown,
        Deselect,
        RenameSelection,
        OpenPalette,
        Take,
        SwapScenes,
        PreviewTransition,
        QuickTransition1,
        QuickTransition2,
        QuickTransition3,
        QuickTransition4,
        AddMarker,
        SelectAll,
        OpenSettings,
        OpenAudioSettings,
        ConnectionsSettings,
        VoicesSettings,
        ToggleRotateTool,
        ToggleMics,
        GroupSelection,
        UngroupSelection,
        CreateEmpty,
        CreateEmptyChild,
        CopySelection,
        CutSelection,
        PasteObjects,
        DuplicateSelection,
        BringToFront,
        SendToBack,
        BringForward,
        SendBackward,
        ToggleObjectVisible,
        ToggleObjectLocked,
        MoveOutOfParent,
        FillCanvas,
        SaveAsPrefab,
        ZoomIn,
        ZoomOut,
        ZoomToFit,
        ZoomToActual,
        ToggleCanvasFullscreen,
        Scene1,
        Scene2,
        Scene3,
        Scene4,
        Scene5,
        Scene6,
        Scene7,
        Scene8,
        Scene9,
        ShowLibrary,
        LayoutEdit,
        LayoutLive,
        LayoutMinimal,
        SaveLayoutMode,
        ShowLive,
        ShowEditor
    ]
);

/// The three places (docs/plans/screen-studio.md, "Library, Live, Editor").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Library,
    Live,
    Editor,
}

/// The switcher's shortcuts: ⌃1–⌃3 on macOS (⌘1–⌘9 are scenes); Alt+1–3 on Windows, where
/// Ctrl+1–9 are the scenes.
const PLACE_KEYS: [&str; 3] = if cfg!(windows) { ["alt-1", "alt-2", "alt-3"] } else { ["ctrl-1", "ctrl-2", "ctrl-3"] };

/// Whether a text field has the keyboard. Fields pass on keys they don't use (Backspace with
/// nothing before the cursor, Enter, Esc), which must not then act on the show.
/// A copy started by a screenshot or check hook (`LIGHTAIR_OPEN`): its layouts aren't saved.
fn hooked() -> bool {
    std::env::var_os("LIGHTAIR_OPEN").is_some()
}

/// The Editor's arrangement is saved and put back: always, except for a hook other than the
/// check driver (which steps through it on purpose).
fn editor_layouts_kept() -> bool {
    std::env::var("LIGHTAIR_OPEN").map_or(true, |v| v == "check-driver")
}

fn typing(window: &Window) -> bool {
    window.context_stack().iter().any(|c| c.contains("Input"))
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(PLACE_KEYS[0], ShowLibrary, Some("Studio")),
        KeyBinding::new(PLACE_KEYS[1], ShowLive, Some("Studio")),
        KeyBinding::new(PLACE_KEYS[2], ShowEditor, Some("Studio")),
    ]);
    // layouts (modes): ⌘⌥1 Edit, ⌘⌥2 Live, ⌘⌥3 Minimal (Ctrl+Alt on Windows)
    cx.bind_keys([
        KeyBinding::new(crate::ui::key("cmd-alt-1"), LayoutEdit, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-alt-2"), LayoutLive, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-alt-3"), LayoutMinimal, Some("Studio")),
    ]);
    cx.bind_keys([
        KeyBinding::new(crate::ui::key("cmd-z"), Undo, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-z"), Redo, Some("Studio")),
        KeyBinding::new("backspace", DeleteSelection, Some("Studio")),
        KeyBinding::new("delete", DeleteSelection, Some("Studio")),
        KeyBinding::new("left", NudgeLeft, Some("Studio")),
        KeyBinding::new("right", NudgeRight, Some("Studio")),
        KeyBinding::new("up", NudgeUp, Some("Studio")),
        KeyBinding::new("down", NudgeDown, Some("Studio")),
        KeyBinding::new("escape", Deselect, Some("Studio")),
        KeyBinding::new("enter", RenameSelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-k"), OpenPalette, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-enter"), Take, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-enter"), SwapScenes, Some("Studio")),
        KeyBinding::new(crate::ui::key("alt-cmd-enter"), PreviewTransition, Some("Studio")),
        KeyBinding::new("alt-1", QuickTransition1, Some("Studio")),
        KeyBinding::new("alt-2", QuickTransition2, Some("Studio")),
        KeyBinding::new("alt-3", QuickTransition3, Some("Studio")),
        KeyBinding::new("alt-4", QuickTransition4, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-m"), AddMarker, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-a"), SelectAll, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-,"), OpenSettings, Some("Studio")),
        // (never a plain letter: it would take that letter from anything being typed)
        KeyBinding::new(crate::ui::key("cmd-shift-e"), ToggleRotateTool, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-m"), ToggleMics, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-g"), GroupSelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-="), ZoomIn, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-+"), ZoomIn, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd--"), ZoomOut, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-0"), ZoomToFit, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-alt-0"), ZoomToActual, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-f"), ToggleCanvasFullscreen, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-c"), CopySelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-x"), CutSelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-v"), PasteObjects, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-d"), DuplicateSelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-]"), BringToFront, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-["), SendToBack, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-]"), BringForward, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-["), SendBackward, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-h"), ToggleObjectVisible, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-l"), ToggleObjectLocked, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-g"), UngroupSelection, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-shift-n"), CreateEmpty, Some("Studio")),
        KeyBinding::new("alt-shift-n", CreateEmptyChild, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-1"), Scene1, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-2"), Scene2, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-3"), Scene3, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-4"), Scene4, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-5"), Scene5, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-6"), Scene6, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-7"), Scene7, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-8"), Scene8, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-9"), Scene9, Some("Studio")),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum DragMode {
    Move,
    Resize(Corner),
    /// Turn around the box centre.
    Rotate,
    /// ⌥ + corner: crop the source; `size` is the source's pixel size.
    Crop(Corner, (f32, f32)),
    /// Crop mode: an edge handle crops one side.
    CropEdge(geo::Edge, (f32, f32)),
    /// ⌥-drag inside: slides the picture under its crop.
    CropPan((f32, f32)),
    /// The bottom knob: tilt in 3D, both axes.
    Tilt,
    /// A rotate-gizmo ring: tilt around one axis.
    TiltAxis(geo::Axis),
}

/// A handle of the selected object, for hover and drag feedback.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Handle {
    Gizmo(geo::Axis),
    Rotate,
    Tilt,
    Corner(Corner),
    Edge(geo::Edge),
    /// ⌥ inside a cropped picture: slide it under the crop.
    Pan,
}

impl DragMode {
    /// The handle this drag holds (lit up while dragging).
    fn handle(self, gizmo: bool) -> Option<Handle> {
        Some(match self {
            DragMode::Move => return None,
            DragMode::Resize(c) | DragMode::Crop(c, _) => Handle::Corner(c),
            DragMode::Rotate if gizmo => Handle::Gizmo(geo::Axis::Z),
            DragMode::Rotate => Handle::Rotate,
            DragMode::CropEdge(e, _) => Handle::Edge(e),
            DragMode::CropPan(_) => Handle::Pan,
            DragMode::Tilt => Handle::Tilt,
            DragMode::TiltAxis(a) => Handle::Gizmo(a),
        })
    }

    fn is_crop(self) -> bool {
        matches!(self, DragMode::Crop(..) | DragMode::CropEdge(..) | DragMode::CropPan(..))
    }
}

/// The resize cursor along a direction (degrees, screen space).
fn resize_cursor(degrees: f32) -> CursorStyle {
    match (degrees / 45.0).round().rem_euclid(4.0) as i32 {
        0 => CursorStyle::ResizeLeftRight,
        1 => CursorStyle::ResizeUpLeftDownRight,
        2 => CursorStyle::ResizeUpDown,
        _ => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// How long crop view stays after a crop drag (another crop handle can be grabbed meanwhile),
/// and how long its ghost takes to fade out.
const CROP_LINGER: std::time::Duration = std::time::Duration::from_millis(700);
const CROP_FADE: std::time::Duration = std::time::Duration::from_millis(240);

/// Distance of the rotation handle above the selection, in screen pixels.
const ROTATE_OFFSET: f32 = 22.0;

struct Drag {
    scene: Id,
    object: Id,
    canvas: Id,
    mode: DragMode,
    start: (f32, f32),
    layout: Layout,
    /// Other selected objects moving with it (Move only), with their starting layouts.
    others: Vec<(Id, Layout)>,
    /// Whether the pointer moved (a still click on the 3D knob toggles the rotate gizmo).
    moved: bool,
}

/// Sources' pixel sizes and when they were last read.
type SizeCache = (Option<Instant>, HashMap<Id, (u32, u32)>);

/// A source's list choices: (label, setting value).
type SourceOptions = Vec<(String, serde_json::Value)>;

/// A selection box being dragged: canvas, start, current point (canvas units), adding (⇧).
type Marquee = (Id, (f32, f32), (f32, f32), bool);

/// A crop bar on a side: its two ends on the stage, and whether it is lit.
type CropBar = ((f32, f32), (f32, f32), bool);

/// A rotate-gizmo ring to paint: colour, stroke width, points on the stage.
type Ring = (Hsla, f32, Vec<(f32, f32)>);

/// Snap guides shown while dragging: (vertical?, canvas coordinate).
type Guides = Vec<(bool, f32)>;

pub struct StudioWindow {
    studio: Entity<Studio>,
    /// Windows: the menu bar at the left of the title bar.
    #[cfg(windows)]
    menu_bar: Entity<gpui_kit::component::menu::AppMenuBar>,
    mixer: Entity<MixerPanel>,
    /// The mixer's dock panel: its strips and the meter overlay.
    mixer_dock: Entity<MixerDock>,
    outputs: Entity<OutputsPanel>,
    /// Every destination's chat (a tab beside Outputs).
    chat: Entity<crate::chat_panel::ChatPanel>,
    /// Follows, subs, donations and raids (a tab beside Chat).
    activity: Entity<crate::activity_panel::ActivityPanel>,
    /// PiAir, the AI co-host (crate::piair); the co-host object's Inspector sections; what the
    /// co-host check last did (shell/cohost.rs); an AI co-host is being added (the library open).
    pub(crate) piair: crate::piair::Host,
    /// The co-host's card in the Inspector, and its own window (a sheet like Settings).
    cohost_view: Entity<crate::piair::view::CohostView>,
    cohost_window: Entity<crate::piair::view::CohostView>,
    cohost: cohost::CohostSync,
    adding_cohost: bool,
    /// Settings' page content (a development aid scrolls it for captures).
    settings_scroll: ScrollHandle,
    /// How each platform shows the stream (a tab beside Activity).
    stream: Entity<crate::stream_panel::StreamPanel>,
    /// Automations (a tab beside the mixer).
    automations_panel: Entity<crate::automations_panel::AutomationsPanel>,
    /// First click on "End stream" arms it; a second click within 3 s ends the stream.
    confirm_end: Option<Instant>,
    /// One preview per canvas (the primary one renders the main canvas).
    previews: HashMap<Id, Preview>,
    /// Some window of the app is on screen (not minimised, hidden or fully covered); the previews
    /// and monitors rest while none is.
    awake: bool,
    /// This window is on screen (as the platform last told).
    window_visible: bool,
    /// Library, Live or Editor.
    place: Place,
    pub(crate) library: Entity<crate::library::Library>,
    pub(crate) editor: Entity<crate::editor::EditSession>,
    /// The Editor's panels, reading `editor`.
    editor_view: Entity<crate::editor::EditorView>,
    /// A Studio studio_take's countdown: when it began.
    studio_take_countdown: Option<Instant>,
    /// A program preview made for the Library's stills, and the stills it's for.
    thumbnail_shot: Option<(Preview, Vec<crate::studio::ThumbnailRequest>)>,
    /// Screen bounds of each visible canvas's stage, from the last frame.
    stage_bounds: Rc<RefCell<HashMap<Id, Bounds<Pixels>>>>,
    /// The middle of the canvas area (measured as it's drawn, before the stages): canvases side
    /// by side zoom about it together.
    stage_centre: Rc<std::cell::Cell<Option<(f32, f32)>>>,
    /// The canvas being edited (tabs), or all canvases side by side.
    active_canvas: Option<Id>,
    side_by_side: bool,
    focus: FocusHandle,
    /// Settings, focused while a shortcut is being set (so the keys pressed reach it).
    settings_focus: FocusHandle,
    /// Takes the keys pressed while a global shortcut is being set, before the window's own
    /// shortcuts would.
    _shortcut_keys: Subscription,
    drag: Option<Drag>,
    guides: Guides,
    add_menu: bool,
    /// Inspector sections the user collapsed, slider states, and the source/effect whose looks
    /// dialog is open.
    collapsed: RefCell<std::collections::HashSet<&'static str>>,
    /// Each Inspector section's height on its way (`inspector::section`), and what the
    /// Inspector shows (sections start at rest when it changes).
    section_folds: Rc<RefCell<HashMap<&'static str, inspector::SectionFold>>>,
    inspector_subject: RefCell<u64>,
    /// Something drawn this frame is still moving (ui::motion): the panel drawing it asks for
    /// the next frame (`ShellPanel::render`). Never set at rest.
    motion_frame: std::cell::Cell<bool>,
    /// An effect the mixer asked to see: the Inspector scrolls to its card, then the card pops.
    effect_focus: Rc<RefCell<Option<effects::EffectFocus>>>,
    sliders: RefCell<HashMap<String, inspector::BoundSlider>>,
    /// A screen's Zoom and clicks panel.
    zoom_clicks: crate::zoom_clicks::State<Self>,
    /// An Inspector number being dragged, or typed into.
    /// The inspector's number being dragged or typed (crate::number_field).
    number_fields: crate::number_field::Fields<StudioWindow>,
    /// The Effect catalog sheet, when open.
    effect_sheet: Option<effects::EffectSheet>,
    /// What each source's face effects see (polled while it's selected).
    presence: std::collections::HashMap<Id, effects::Presence>,
    /// What each avatar is doing (polled while it's selected), and the last Calibrate's word.
    avatar_status: std::collections::HashMap<Id, lightair_host::avatar::Status>,
    avatar_note: Option<(Id, String)>,
    /// The avatar library, its sheet, the "Pin to" picker, and the library entries whose picture
    /// was taken (or tried) since launch.
    avatar_library: crate::avatar_library::Library,
    library_sheet: Option<avatar_sheets::LibrarySheet>,
    anchor_sheet: Option<avatar_sheets::AnchorSheet>,
    avatar_pictures: HashSet<Id>,
    /// Library pictures to take from their files, one at a time, and whether one is being taken.
    picture_queue: std::collections::VecDeque<Id>,
    picture_busy: bool,
    /// The Avatar section's shortcut list is open; an expression waiting for its keys (avatar
    /// source, expression; "" for none).
    expression_keys_open: bool,
    expression_capture: Option<(Id, String)>,
    /// PNGtubers whose push to talk is held now; one waiting for its keys.
    push_to_talk_on: HashSet<Id>,
    push_to_talk_capture: Option<Id>,
    /// A track's push to talk or push to mute key (true) or mute key (false) being chosen.
    track_key_capture: Option<(Id, bool)>,
    /// Check tracking's 15 s: the avatar and when it began.
    tracking_check: Option<(Id, Instant)>,
    /// Effect control groups toggled from their default (first open, the rest closed).
    fx_groups: std::collections::HashSet<String>,
    /// Colour pickers of the selected object's effects, by "effect:key".
    colour_pickers: std::collections::HashMap<String, effects::ColourPicker>,
    /// Colour controls of text, colour objects and widgets.
    colours: colour_field::ColourFields,
    /// Widgets whose code is kept in a folder: what the folder held when last looked at; and
    /// the task looking (`widget_props::sync_widget_folders`).
    widget_folders: HashMap<Id, lightair_widgets::Custom>,
    /// The Inspector's scrolling (a screenshot hook scrolls it).
    inspector_scroll: ScrollHandle,
    folder_watch: Option<Task<()>>,
    /// A text object being typed into on the canvas.
    canvas_text: Option<canvas_text::CanvasText>,
    /// Open plugin editor windows, by effect.
    plugin_editors: std::collections::HashMap<Id, crate::plugin_editor::Editor>,
    /// The installed plugins (scanned when the audio catalog first opens).
    plugin_list: Option<std::sync::Arc<Vec<lightair_host::plugins::PluginInfo>>>,
    /// The transition tile playing its preview (under the pointer), and since when.
    transition_hover: Option<(usize, Instant)>,
    /// The scene's transition being edited is its rule for switching from this scene:
    /// (the scene, the scene it comes from).
    transition_from: Option<(Id, Id)>,
    /// Scene folders closed in the Scenes panel (by name).
    collapsed_folders: HashSet<String>,
    /// The scene list on its way: folders folding, scenes added or removed.
    scene_motion: RefCell<SceneMotion>,
    /// MIDI mappings' devices, the next control being learned, what each mapping last sent
    /// back, and a fader move in progress (one undo step).
    pub(super) midi: crate::midi_map::MidiHub,
    pub(super) midi_learn: bool,
    midi_sent: HashMap<usize, u8>,
    midi_gesture: Option<Instant>,
    /// The object showing crop handles instead of resize handles.
    crop_mode: Option<Id>,
    crop_preview_sent: Option<(Id, Id, Id)>,
    /// The rotate gizmo (Unity-style rings) is showing, and which ring is under the pointer.
    rotate_tool: bool,
    gizmo_hover: Option<geo::Axis>,
    /// The handle under the pointer (nothing dragged).
    hover_handle: Option<Handle>,
    /// The pointer over the canvas: canvas and canvas point (drag readouts sit by it).
    pointer: Option<(Id, (f32, f32))>,
    /// Bumped by every crop drag and exit, so a pending exit can tell it's stale.
    crop_epoch: u64,
    /// Crop view is fading out (its handles are already gone).
    crop_leaving: bool,
    /// Bumped by every grab, restarting the grabbed handle's pop.
    grabs: usize,
    /// Hierarchy rows folded shut.
    collapsed_objects: HashSet<Id>,
    /// The Hierarchy's rows on their way: groups folding, rows added or removed.
    tree_motion: RefCell<hierarchy::TreeMotion>,
    /// Where a row being dragged in the Hierarchy would land.
    tree_drop: Option<(Id, hierarchy::TreeDrop)>,
    /// The assets folder's files, and when they were read.
    asset_cache: RefCell<(Option<Instant>, Vec<assets::Asset>)>,
    selected_asset: Option<PathBuf>,
    /// The folder of the assets folder Assets shows (`None`: the assets folder itself).
    asset_folder: Option<PathBuf>,
    /// Files from Finder being dragged over the Hierarchy: how many, and when last seen.
    file_drag: Option<(usize, Instant)>,
    /// Canvas zoom (1 = the canvas fits the stage) and pan (screen pixels from centred).
    zoom: f32,
    pan: (f32, f32),
    /// The performance panel under the FPS readout is open.
    perf_open: bool,
    /// Each `revealed` element's own width, as last drawn.
    widths: Rc<RefCell<HashMap<&'static str, f32>>>,
    /// The FPS · ms readout (its own view: it redraws every second, the window doesn't).
    perf: Entity<PerformanceView>,
    /// The recording drive's free space, at the footer's right.
    storage: Entity<storage_readout::StorageReadout>,
    /// Library · Live · Editor: each tab's place and width as last drawn, and where the chosen
    /// one's background is on its way.
    place_tabs: Rc<RefCell<PlaceTabs>>,
    place_pill: RefCell<Option<PillEase>>,
    /// The devices connected now (looked at every few seconds) and whether the console is open.
    connected: Option<crate::console::Connected>,
    console_open: bool,
    /// The console's device items, for the workspace they were looked at in.
    console_devices: std::cell::RefCell<Option<(std::sync::Weak<lightair_model::Workspace>, Vec<crate::console::Attention>)>>,
    /// The status bar's plugin activity overlay is open.
    plugin_activity_open: bool,
    /// A script plugin's file picker is up.
    pub(crate) script_pick_open: bool,
    /// The canvas in a window of its own (shell/panel_window), and its window.
    panel_windows: Vec<(gpui_kit::component::dock::PanelId, AnyWindowHandle, Entity<panel_window::PanelWindow>)>,
    /// Floating dock windows (shell/dock_windows) and their docks.
    dock_windows: Vec<(AnyWindowHandle, Entity<gpui_kit::component::dock::DockArea>)>,
    /// The arrangement's save, a moment after the last change.
    layout_save: Option<Task<()>>,
    /// The main window's frame and display, as last drawn (new floating windows open beside it).
    main_bounds: Bounds<Pixels>,
    main_display: Option<u64>,
    /// The mixer is in a floating window (its meters then move on their own).
    mixer_floating: bool,
    /// Floating windows put away while the canvas is full screen.
    floating_stash: Option<Vec<dock_windows::FloatingLayout>>,
    /// The Editor's own dock (shell/editor_dock), made when it first shows; its canvas's window.
    editor_dock: Option<editor_dock::EditorDock>,
    editor_canvas_window: Option<AnyWindowHandle>,
    /// Each place's floating windows, put away while the other place shows.
    live_parked: Option<Vec<dock_windows::FloatingLayout>>,
    editor_parked: Option<Vec<dock_windows::FloatingLayout>>,
    /// macOS's camera effects as last set (`effects::sync_macos_effects`); `None` before the
    /// first look.
    macos_fx: Option<effects::MacosEffects>,
    /// A pan drag: where the pointer started and the pan then.
    panning: Option<(Point<Pixels>, (f32, f32))>,
    /// Space is held: dragging the canvas pans it.
    space_down: bool,
    /// Sources' pixel sizes, refreshed a few times a second: frames and handles hug the picture.
    sizes: RefCell<SizeCache>,
    /// The media sources the host says it can't read, as last drawn (a change redraws).
    cant_read_seen: RefCell<Vec<(Id, lightair_host::media_source::CantRead)>>,
    /// The source picker, and fetched source lists per (source, setting).
    source_picker: Option<source::SourcePicker>,
    source_cache: RefCell<HashMap<(Id, &'static str), SourceOptions>>,
    /// Lists asked of the engine and not answered yet (they come in the background).
    source_asked: RefCell<HashSet<(Id, &'static str)>>,
    /// The Add Object picker, while open.
    add_object: Option<add_object::AddObject>,
    /// Camera devices (label, id), refreshed when the Add Object menu opens.
    camera_devices: Vec<(String, String)>,
    /// The open inline rename field in the Objects or Scenes list.
    renaming: Option<Renaming>,
    /// Studio mode (docs/07-scenes-objects-canvas.md): the stage shows the selected scene, a
    /// monitor shows Program, and Take puts the selected scene on air.
    cue_scenes: bool,
    /// What the stage's picture in Studio mode was last asked for: (scene, canvas, workspace).
    studio_preview_asked: Option<(Option<Id>, Id, u64)>,
    /// Canvases whose engine canvas is being asked for (their previews come with the answer).
    canvases_asked: HashSet<Id>,
    program_monitor: Option<Preview>,
    /// The Scopes panel's link and which picture it measures, while the panel is shown.
    scope_aim: Option<(lightair_render::scopes::ScopeLink, scopes_panel::Source)>,
    /// What the Program column's picture last showed: frames seen, a signature of the picture and
    /// how many times it changed (`StudioWindow::monitor_changes`).
    monitor_seen: std::cell::Cell<(u64, u64, u64)>,
    /// Inspector content sections (text field, media status).
    props: object_props::ObjectProps,
    /// Safe-area overlay shown on landscape and on vertical stages.
    safe_landscape: Option<Profile>,
    safe_vertical: Option<Profile>,
    /// The open command palette (⌘K).
    palette: Option<palette::Palette>,
    /// The Go Live review sheet, while open.
    go_live_sheet: Option<golive::GoLiveSheet>,
    /// Quitting while live or recording (quit_sheet.rs): the sheet, the banner after a script's refused quit.
    quit_sheet: Option<quit_sheet::QuitSheet>,
    quit_banner: Option<std::time::Instant>,
    quit_ticking: bool,
    /// Packages: the Export as package sheet, and drops of package files (shell/packages.rs).
    packages: packages::PackagesUi,
    /// A drag-to-select box on the canvas: canvas, start and current point (canvas units), and
    /// whether it adds to the selection (⇧).
    marquee: Option<Marquee>,
    /// The Add canvas row, with its custom width and height fields.
    settings_open: bool,
    settings_page: settings::Page,
    /// Settings' search field (shell/settings/search.rs), and whether its results show (a page
    /// opened from them leaves the query in place).
    settings_search: Entity<gpui_kit::component::input::InputState>,
    settings_results: bool,
    /// Settings has just opened: its search empties and takes the keyboard on the next draw.
    settings_arrive: bool,
    /// First-run setup, while open (shell/onboarding.rs).
    onboarding: Option<onboarding::Onboarding>,
    /// A canvas being edited in Settings › Canvases.
    canvas_edit: Option<settings::CanvasEdit>,
    /// Settings › Shortcuts is waiting for the keys of this global shortcut.
    shortcut_capture: Option<crate::shortcuts::GlobalAction>,
    /// An Editor command's keys being chosen (Settings › Shortcuts).
    editor_key_capture: Option<crate::editor::commands::Cmd>,
    /// Settings › AI co-host: the field for adding an allowed site (AI streamer mode).
    streamer_site: Option<Entity<gpui_kit::component::input::InputState>>,
    /// Settings › Streaming: a custom encrypted DNS address being typed.
    dns_custom: Option<Entity<gpui_kit::component::input::InputState>>,
    shortcut_note: Option<String>,
    /// Monitoring devices, read when the Audio page opens.
    headphones_devices: Vec<(String, String)>,
    prefs: crate::prefs::Preferences,
    /// The remote API (obs-websocket, JSON-RPC, MCP).
    remote: remote::Remote,
    /// Automations (docs/plans/live-integrations.md, 2.6).
    pub(crate) automations: lightair_automation::Automations,
    /// The Permissions page is being refreshed.
    permissions_watch: std::cell::Cell<bool>,
    /// Heart rate being read (Pulsoid): set to stop it.
    heart_rate: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// What pairing with a Hue bridge is doing (None: idle).
    hue_note: Option<String>,
    /// Official sign-ins (OAuth): what each under way or just failed says.
    sign_ins: Entity<crate::sign_in::SignIns>,
    /// The canvas preview drawn under the UI (macOS: native_preview), the canvases whose
    /// previews show in it, and where each canvas's picture is (window points), as laid out.
    native: std::rc::Rc<RefCell<Option<crate::native_preview::NativePreview>>>,
    native_layers: HashSet<Id>,
    /// The canvas in a window of its own: that window's layer under its UI (made when the
    /// window first draws), and whether the previews show in it now.
    canvas_out: bool,
    canvas_native: crate::native_preview::Shared,
    layers_out: bool,
    /// The virtual camera's panel (its ⌄) and its window.
    vcam: vcam_panel::VcamUi,
    /// The privacy cut's popover (the cut itself is `lightair_host::program::privacy`).
    privacy_ui: privacy::PrivacyUi,
    /// Studio mode's Program column: the T-bar, the take under way, the quick transitions' popover.
    studio_ui: studio_mode::StudioUi,
    /// This window (the canvas tells it from its own).
    main_window: Option<AnyWindowHandle>,
    native_rects: std::rc::Rc<RefCell<HashMap<Id, Bounds<Pixels>>>>,
    /// Resizable, collapsible, rearrangeable panels (built on first render).
    dock: Option<Entity<gpui_kit::component::dock::DockArea>>,
    /// The panels the dock arranges, kept so modes can arrange them again.
    dock_panels: Option<docking::DockPanels>,
    /// The Add canvas sheet, while open.
    canvas_sheet: Option<canvas_sheet::CanvasSheet>,
    /// The Invite a guest sheet, while open.
    guest_sheet: Option<guests::GuestSheet>,
    /// The guests' side: the overview of their recordings, Connect Cloudflare, Settings' tests.
    guests_ui: guests::GuestsUi,
}

const HANDLE: f32 = 10.0;
/// How close (screen px) the pointer must be to a gizmo ring.
const GIZMO_TOL: f32 = 6.0;

/// The rotate gizmo's radius in canvas units: most of the picture, but never tiny on screen.
fn gizmo_radius(l: &Layout, scale: f32) -> f32 {
    (l.width.min(l.height) * 0.42).max(56.0 / scale)
}
const SNAP_PX: f32 = 8.0;


/// A new display capture: the main display (macOS names it; Windows takes the primary one), with
/// the pointer, without Lightair's own windows.
pub(crate) fn display_settings() -> serde_json::Value {
    let mut settings = json!({"mode": lightair_model::kinds::DISPLAY, "cursor": true, "hide_obs": true});
    if let Some(uuid) = lightair_host::displays::main_display_uuid() {
        settings["display"] = uuid.into();
    }
    settings
}

impl StudioWindow {
    pub fn new(studio: Entity<Studio>, preview: Preview, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // drawn again when it comes back to the front (changes made while another window or
        // Space covered it, the canvas full screen, weren't drawn)
        cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
        // minimised, hidden or covered: the stage and monitors stop being drawn at once; shown
        // again, drawn at once (the compositor idles meanwhile unless an output needs it)
        let me = cx.weak_entity();
        window
            .observe_window_visibility(move |v, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.window_visible = v.is_visible();
                    this.sync_activity(cx);
                });
            })
            .detach();
        // the system turned light or dark: followed when Lightair looks as the system does
        cx.observe_window_appearance(window, |_, window, cx| crate::ui::system_appearance_changed(window.appearance(), cx))
            .detach();
        cx.observe_in(&studio, window, |this, studio, window, cx| {
            this.sync_studio_preview(cx);
            this.prune_plugin_editors(cx);
            this.tell_remote(cx);
            if let Some(req) = studio.update(cx, |s, _| s.ui_request.take()) {
                this.take_ui_request(req, window, cx);
            }
            cx.notify()
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Shortcuts that work in any app: registered now, handled as they come.
        let saved = crate::prefs::load_from(&crate::prefs::path());
        crate::shortcuts::register_all(&saved.global_shortcuts.iter().map(|h| (h.action, h.keys.clone())).collect::<Vec<_>>());
        // a newer Lightair: looked for at launch and every few hours (Settings › About)
        crate::updater::set_beta(saved.beta_updates.unwrap_or_else(crate::updater::running_beta));
        crate::updater::start(|| crate::prefs::load_from(&crate::prefs::path()).check_updates);
        // Face effects' "no face in view" hints.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                if this
                    .update(cx, |this, cx| {
                        this.refresh_presence(cx);
                        this.refresh_avatar(cx);
                        this.sync_avatars(cx);
                        // (also when the window isn't drawing)
                        this.take_thumbnails(cx);
                        this.sync_activity(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // What changes on its own (clocks, thumbnails coming in, a countdown) is redrawn at a
        // pace, not at every display refresh: live pictures redraw their own panels when they
        // have a frame (docking), meters theirs (mixer).
        cx.spawn(async move |this, cx| {
            let mut n = 0u32;
            let mut shown = Timed::default();
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(33)).await;
                n = n.wrapping_add(1);
                let alive = this.update(cx, |this, cx| {
                    // the Library's stills, as soon as their picture has come (nothing shown)
                    if this.thumbnail_shot.is_some() {
                        this.take_thumbnails(cx);
                    }
                    // (at rest nothing redraws: only while something on screen changes with time,
                    // and the clocks when the second they show changes)
                    if this.moving() {
                        cx.notify();
                    } else if n.is_multiple_of(3) {
                        let now = this.timed(cx);
                        if now != shown || (n.is_multiple_of(15) && this.paced(cx)) {
                            shown = now;
                            cx.notify();
                        }
                    }
                    // the preview under the UI follows its pictures' new sizes (Windows)
                    if let Some(n) = this.native.borrow_mut().as_mut() {
                        n.refit();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // Chromium for web page sources: driven from this (the main) thread, often while pages
        // are open, and now and then to pick up the first one asked for.
        // It runs when Chromium asks (CEF's external pump): a page that animates asks often, a
        // still page now and then, none never.
        // running packages asking for optional permissions: shown one at a time
        Self::watch_permission_asks(cx);
        let (wake, mut woken) = futures_channel::mpsc::unbounded::<()>();
        let wake = parking_lot::Mutex::new(wake);
        lightair_web::set_waker(move || {
            let _ = wake.lock().unbounded_send(());
        });
        cx.spawn(async move |this, cx| {
            use futures_util::StreamExt;
            loop {
                lightair_web::pump();
                let wait = lightair_web::next_pump();
                if !wait.is_zero() {
                    let timer = cx.background_executor().timer(wait);
                    let _ = futures_util::future::select(timer, woken.next()).await;
                }
                while woken.try_recv().is_ok() {}
                if this.upgrade().is_none() {
                    break;
                }
            }
        })
        .detach();
        // The badge by the real pointer while viewers see the screen zoomed in (on the user's
        // screen only): following the pointer every frame while shown.
        cx.spawn(async move |this, cx| {
            let mut badge: Option<lightair_platform::pointer_badge::Badge> = None;
            loop {
                let zoom = lightair_host::pointer::live_zoom();
                if zoom.is_some() && badge.is_none() {
                    badge = lightair_platform::pointer_badge::Badge::new();
                }
                if let Some(b) = &mut badge {
                    b.show(zoom.is_some());
                }
                cx.background_executor().timer(std::time::Duration::from_millis(if zoom.is_some() { 16 } else { 100 })).await;
                if this.upgrade().is_none() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(40)).await;
                // macOS's camera effects follow the scene on air (at once, not on a slow timer)
                if this.update(cx, |this, cx| {
                    this.sync_macos_effects(cx);
                    this.sync_cohost(cx);
                    this.sync_track_keys(cx);
                })
                .is_err()
                {
                    break;
                }
                let pressed = crate::shortcuts::take_pressed();
                let released = crate::shortcuts::take_released();
                if this.update_in(cx, |this, window, cx| this.poll_midi(window, cx)).is_err() {
                    break;
                }
                if pressed.is_empty() && released.is_empty() {
                    continue;
                }
                let alive = this.update_in(cx, |this, window, cx| {
                    for action in pressed {
                        this.global_action(action, window, cx);
                    }
                    for action in released {
                        this.track_key_released(action, cx);
                        this.global_release(action, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        // the program over RTSP, as chosen last time
        if crate::prefs::load_from(&crate::prefs::path()).rtsp_output {
            let encoders = studio.read(cx).engine().capabilities.encoders.clone();
            studio.read(cx).engine().post(move |_| {
                if let Err(e) = lightair_host::rtsp::set(true, &encoders) {
                    tracing::warn!(%e, "RTSP");
                }
            });
        }
        // the program over NDI, as chosen last time
        let ndi = crate::prefs::load_from(&crate::prefs::path()).ndi_output;
        if !ndi.is_empty() {
            studio.read(cx).engine().post(move |_| {
                if let Err(e) = lightair_host::ndi::set_output(&ndi) {
                    tracing::warn!(%e, "NDI output");
                }
            });
        }
        let native: crate::native_preview::Shared = Default::default();
        let mixer = cx.new(|cx| MixerPanel::new(crate::mixer::MixerDoc::Live(studio.clone()), native.clone(), cx));
        let mixer_dock = cx.new(|cx| MixerDock::new(mixer.clone(), cx));
        let sign_ins = cx.new(|_| crate::sign_in::SignIns::new(studio.clone()));
        cx.observe(&sign_ins, |_, _, cx| cx.notify()).detach();
        let outputs = cx.new(|cx| OutputsPanel::new(studio.clone(), sign_ins.clone(), cx));
        let chat = cx.new(|cx| crate::chat_panel::ChatPanel::new(studio.clone(), window, cx));
        let activity = cx.new(|cx| crate::activity_panel::ActivityPanel::new(studio.clone(), cx));
        let stream = cx.new(|cx| crate::stream_panel::StreamPanel::new(studio.clone(), window, cx));
        cx.subscribe(&stream, |this, _, _: &crate::stream_panel::OpenConnections, cx| {
            this.open_settings(settings::Page::Connections, cx)
        })
        .detach();
        // someone signed in or out: the Stream panel looks again
        {
            let stream = stream.clone();
            cx.observe(&sign_ins, move |_, _, cx| stream.update(cx, |s, _| s.look_again())).detach();
        }
        // Its Add destination dialog is drawn over the whole window: redrawn while it's open,
        // and once as it closes.
        {
            let mut shown = false;
            cx.observe(&outputs, move |_, outputs, cx| {
                let open = outputs.read(cx).dialog_open();
                if open || shown {
                    cx.notify();
                }
                shown = open;
            })
            .detach();
        }
        cx.subscribe(&outputs, |this, _, _: &crate::outputs_panel::AddVerticalCanvas, cx| {
            this.add_canvas(Canvas::vertical(), cx)
        })
        .detach();
        cx.subscribe(&outputs, |this, _, _: &crate::outputs_panel::OpenRecordingSettings, cx| {
            this.open_settings(settings::Page::Recording, cx)
        })
        .detach();
        let primary = studio.read(cx).workspace().primary_canvas().id;
        let library = cx.new(|cx| crate::library::Library::new(studio.clone(), window, cx));
        cx.observe(&library, |this, library, cx| {
            if let Some(dir) = library.update(cx, |l, _| l.open_workspace.take()) {
                this.open_workspace(dir, cx);
            }
            if let Some(name) = library.update(cx, |l, _| l.new_workspace.take()) {
                this.new_workspace(&name, cx);
            }
            if let Some((_, id)) = library.update(cx, |l, _| l.open_in_editor.take()) {
                this.show_place(Place::Editor, cx);
                this.editor.update(cx, |e, cx| e.add_item(id, cx));
            }
            if let Some(ids) = library.update(cx, |l, _| l.open_many.take()) {
                this.show_place(Place::Editor, cx);
                this.editor.update(cx, |e, cx| {
                    for id in ids {
                        e.add_item(id, cx);
                    }
                });
            }
            if let Some(parts) = library.update(cx, |l, _| l.open_parts.take()) {
                this.show_place(Place::Editor, cx);
                this.editor.update(cx, |e, cx| e.add_parts(parts, cx));
            }
            cx.notify();
        })
        .detach();
        let remote = Self::new_remote(window, cx);
        let automations = live_api::start_automations(&studio.read(cx).chat, remote.jobs());
        let piair = crate::piair::Host::new(remote.jobs(), studio.read(cx).chat.clone(), studio.read(cx).engine().clone());
        let (cohost_view, cohost_window) = {
            use crate::piair::view::{CohostView, Mode};
            let (h, st) = (piair.clone(), studio.clone());
            let card = cx.new(|cx| CohostView::new(Mode::Card, h.clone(), st.clone(), window, cx));
            let win = cx.new(|cx| CohostView::new(Mode::Window, h, st, window, cx));
            (card, win)
        };
        for view in [&cohost_view, &cohost_window] {
            cx.subscribe_in(view, window, |this, from, ev: &crate::piair::view::CohostEvent, window, cx| match ev {
                crate::piair::view::CohostEvent::OpenConnections => this.open_settings(settings::Page::Connections, cx),
                crate::piair::view::CohostEvent::OpenWindow(page) => {
                    let (source, active) = from.read(cx).source_shown();
                    let page = *page;
                    this.cohost_window.update(cx, |w, cx| {
                        w.set_source(source, active);
                        w.open(page, window, cx);
                    });
                }
            })
            .detach();
        }
        live_api::feed_widgets(automations.clone(), studio.read(cx).widgets.clone());
        let automations_panel = {
            let a = automations.clone();
            let w = studio.read(cx).widgets.clone();
            cx.new(|cx| crate::automations_panel::AutomationsPanel::new(a, w, cx))
        };
        cx.defer_in(window, |this, _, cx| {
            // the first launch on this computer (or after a better setup came): set it up
            if onboarding::due(&this.prefs) {
                this.open_setup(cx);
            }
            this.sync_remote(cx);
            this.sync_control(cx);
            // PiAir's Lightair calls: answered like MCP clients' (crate::piair)
            this.piair.set_handler(this.api_handler(cx));
            // third-party helpers' calls: answered the same way, each checked against its permissions
            crate::helpers_host::init(this.api_handler(cx), this.studio.read(cx).chat.clone());
            // script plugins (their calls go through the same handler)
            crate::scripts_host::init();
            this.keep_helpers_told(cx);
            this.load_connections(cx);
            // what's connected (for the console): looked at every few seconds
            this.watch_devices(cx);
        });
        let editor = {
            let (s, n) = (studio.clone(), native.clone());
            cx.new(|_| {
                let mut e = crate::editor::EditSession::new(s);
                e.native = n;
                e
            })
        };
        // the Editor's changes and exports, told to Remote API clients (editor.changed,
        // editor.export)
        cx.observe(&editor, |this, _, cx| this.tell_remote(cx)).detach();
        let perf = {
            let (studio, window) = (studio.clone(), cx.entity().downgrade());
            cx.new(|cx| PerformanceView::new(studio, window, cx))
        };
        let storage = {
            let studio = studio.clone();
            cx.new(|cx| storage_readout::StorageReadout::new(studio, cx))
        };
        // slow answers (devices, accounts, the system) kept for drawing: draw again when one changes
        crate::slow::watch(cx);
        // the permissions' first answers asked now, off this thread (the setup draws them)
        std::thread::spawn(|| {
            let _ = crate::permissions::all();
        });
        // Settings' search: typing shows its results, Enter opens the first page with a match
        let settings_search =
            cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search settings"));
        cx.subscribe_in(&settings_search, window, |this, _, ev: &gpui_kit::component::input::InputEvent, window, cx| {
            use gpui_kit::component::input::InputEvent;
            match ev {
                InputEvent::Change => this.settings_search_changed(window, cx),
                InputEvent::PressEnter { .. } => this.settings_search_enter(window, cx),
                _ => {}
            }
        })
        .detach();
        // (the details are drawn by the footer's readout, which redraws with each reading)
        Self {
            #[cfg(windows)]
            menu_bar: app_menu::menu_bar(cx),
            previews: HashMap::from([(primary, preview)]),
            awake: true,
            window_visible: window.is_visible(),
            place: Place::Live,
            library,
            editor_view: cx.new(|cx| crate::editor::EditorView::new(editor.clone(), cx)),
            editor,
            thumbnail_shot: None,
            studio_take_countdown: None,
            stage_bounds: Rc::default(),
            stage_centre: Rc::default(),
            active_canvas: Some(primary),
            side_by_side: false,
            mixer,
            mixer_dock,
            outputs,
            chat,
            activity,
            piair,
            cohost_view,
            cohost_window,
            cohost: Default::default(),
            adding_cohost: false,
            settings_scroll: ScrollHandle::new(),
            stream,
            confirm_end: None,
            studio,
            focus,
            settings_focus: cx.focus_handle(),
            _shortcut_keys: {
                let me = cx.entity().downgrade();
                cx.intercept_keystrokes(move |ev, window, cx| {
                    let Some(me) = me.upgrade() else { return };
                    let taken = me.update(cx, |this, cx| {
                        if this.expression_capture.is_some() {
                            this.capture_expression_key(&ev.keystroke, cx);
                            return Some((this.expression_capture.is_none(), this.focus.clone()));
                        }
                        if this.track_key_capture.is_some() {
                            this.capture_track_key(&ev.keystroke, cx);
                            return Some((this.track_key_capture.is_none(), this.focus.clone()));
                        }
                        if this.push_to_talk_capture.is_some() {
                            this.capture_push_to_talk_key(&ev.keystroke, cx);
                            return Some((this.push_to_talk_capture.is_none(), this.focus.clone()));
                        }
                        if this.editor_key_capture.is_some() {
                            this.capture_editor_key(&ev.keystroke, cx);
                            return Some((this.editor_key_capture.is_none(), this.focus.clone()));
                        }
                        this.shortcut_capture?;
                        this.capture_shortcut(&ev.keystroke, cx);
                        Some((this.shortcut_capture.is_none(), this.focus.clone()))
                    });
                    if let Some((done, focus)) = taken {
                        cx.stop_propagation();
                        // set (or cancelled): the window's keys again
                        if done {
                            window.focus(&focus, cx);
                        }
                    }
                })
            },
            drag: None,
            guides: vec![],
            add_menu: false,
            add_object: None,
            collapsed: RefCell::new(["Canvases"].into_iter().collect()),
            section_folds: Default::default(),
            inspector_subject: RefCell::new(0),
            motion_frame: Default::default(),
            effect_focus: Default::default(),
            sliders: RefCell::default(),
            zoom_clicks: Default::default(),
            number_fields: Default::default(),
            effect_sheet: None,
            presence: Default::default(),
            avatar_status: Default::default(),
            avatar_note: None,
            avatar_library: crate::avatar_library::Library::load(),
            library_sheet: None,
            anchor_sheet: None,
            avatar_pictures: HashSet::new(),
            picture_queue: Default::default(),
            picture_busy: false,
            expression_keys_open: false,
            expression_capture: None,
            push_to_talk_on: HashSet::new(),
            push_to_talk_capture: None,
            track_key_capture: None,
            tracking_check: None,
            fx_groups: Default::default(),
            colour_pickers: Default::default(),
            colours: Default::default(),
            widget_folders: Default::default(),
            inspector_scroll: ScrollHandle::new(),
            folder_watch: None,
            canvas_text: None,
            plugin_editors: Default::default(),
            plugin_list: None,
            crop_mode: None,
            transition_hover: None,
            transition_from: None,
            collapsed_folders: HashSet::new(),
            scene_motion: Default::default(),
            midi: crate::midi_map::MidiHub::start(),
            midi_learn: false,
            midi_sent: HashMap::new(),
            midi_gesture: None,
            crop_preview_sent: None,
            rotate_tool: false,
            gizmo_hover: None,
            hover_handle: None,
            pointer: None,
            crop_epoch: 0,
            crop_leaving: false,
            grabs: 0,
            collapsed_objects: HashSet::new(),
            tree_motion: Default::default(),
            tree_drop: None,
            asset_cache: RefCell::new((None, Vec::new())),
            selected_asset: None,
            asset_folder: None,
            file_drag: None,
            zoom: 1.0,
            pan: (0.0, 0.0),
            macos_fx: None,
            perf_open: false,
            widths: Default::default(),
            perf,
            storage,
            place_tabs: Default::default(),
            place_pill: Default::default(),
            connected: None,
            console_open: false,
            console_devices: Default::default(),
            plugin_activity_open: false,
            script_pick_open: false,
            panel_windows: Vec::new(),
            dock_windows: Vec::new(),
            layout_save: None,
            main_bounds: Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.))),
            main_display: None,
            mixer_floating: false,
            floating_stash: None,
            editor_dock: None,
            editor_canvas_window: None,
            live_parked: None,
            editor_parked: None,
            panning: None,
            space_down: false,
            sizes: RefCell::default(),
            cant_read_seen: RefCell::default(),
            source_picker: None,
            source_cache: RefCell::default(),
            source_asked: RefCell::default(),
            camera_devices: vec![],
            renaming: None,
            cue_scenes: false,
            studio_preview_asked: None,
            canvases_asked: HashSet::new(),
            program_monitor: None,
            scope_aim: None,
            monitor_seen: Default::default(),
            props: Default::default(),
            safe_landscape: None,
            safe_vertical: None,
            palette: None,
            go_live_sheet: None,
            quit_sheet: None,
            quit_banner: None,
            quit_ticking: false,
            packages: Default::default(),
            marquee: None,
            canvas_sheet: None,
            guest_sheet: None,
            guests_ui: Default::default(),
            settings_open: false,
            settings_page: settings::Page::General,
            settings_search,
            settings_results: false,
            settings_arrive: false,
            onboarding: None,
            canvas_edit: None,
            shortcut_capture: None,
            editor_key_capture: None,
            streamer_site: None,
            dns_custom: None,
            shortcut_note: None,
            headphones_devices: Vec::new(),
            dock: None,
            dock_panels: None,
            prefs: crate::prefs::load_from(&crate::prefs::path()),
            remote,
            automations,
            heart_rate: None,
            hue_note: None,
            sign_ins,
            permissions_watch: Default::default(),
            automations_panel,
            native,
            native_layers: HashSet::new(),
            canvas_out: false,
            canvas_native: Default::default(),
            layers_out: false,
            vcam: Default::default(),
            privacy_ui: Default::default(),
            studio_ui: Default::default(),
            main_window: None,
            native_rects: Default::default(),
        }
    }

    pub(crate) fn exec(&self, cmd: Command, cx: &mut Context<Self>) {
        self.studio.update(cx, |s, cx| {
            let _ = s.execute(cmd, cx);
        });
    }

    fn start_rename(&mut self, target: RowTarget, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = Some(Renaming::open(target, name, window, cx, |this, commit, window, cx| {
            this.finish_rename(commit, window, cx)
        }));
        cx.notify();
    }

    fn finish_rename(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else { return };
        let workspace = self.studio.read(cx).workspace().clone();
        if commit && let Some(cmd) = renaming.command(&workspace, cx) {
            // a folder's new name goes to every scene in it
            let cmd = match (renaming.target, &cmd) {
                (RowTarget::RenameFolder(scene), Command::SetSceneFolder { folder, .. }) => {
                    let old = workspace.scene(scene).map(|s| s.folder.clone()).unwrap_or_default();
                    let commands: Vec<Command> = workspace
                        .scenes
                        .iter()
                        .filter(|s| !old.is_empty() && s.folder == old)
                        .map(|s| Command::SetSceneFolder { scene: s.id, folder: folder.clone() })
                        .collect();
                    if old.is_empty() {
                        cmd
                    } else {
                        self.collapsed_folders.remove(&old);
                        Command::Batch { label: "Rename folder".into(), commands }
                    }
                }
                _ => cmd,
            };
            self.exec(cmd, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Enter renames the selected object (or the selected scene when no object is selected).
    fn rename_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) else { return };
        match studio.selected_object.and_then(|id| scene.object(id)) {
            Some(object) => {
                let target = RowTarget::Object { scene: scene.id, object: object.id };
                let name = object.name.clone();
                self.start_rename(target, &name, window, cx)
            }
            None => {
                let name = scene.name.clone();
                self.start_rename(RowTarget::Scene(scene.id), &name, window, cx)
            }
        }
    }

    /// Drops `row` onto the row at model index `to` of the same list.
    fn drop_row(&mut self, row: &DraggedRow, onto: RowTarget, to: usize, cx: &mut Context<Self>) {
        let cmd = match (row.target, onto) {
            (RowTarget::Scene(scene), RowTarget::Scene(other)) if scene != other => Command::MoveScene { scene, to },
            (RowTarget::Object { scene, object }, RowTarget::Object { scene: s2, object: other })
                if scene == s2 && object != other =>
            {
                Command::MoveObject { scene, object, to }
            }
            _ => return,
        };
        self.exec(cmd, cx);
    }

    /// A row's name, or the rename field when it's being renamed.
    fn row_label(&self, target: RowTarget, name: &str, color: Hsla) -> AnyElement {
        match &self.renaming {
            Some(r) if r.target == target => div()
                .flex_1()
                .min_w_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(gpui_kit::component::input::Input::new(&r.input).small())
                .into_any_element(),
            _ => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(color)
                .child(name.to_string())
                .into_any_element(),
        }
    }

    /// Selects just this object (or nothing).
    fn select_object(&mut self, object: Option<Id>, cx: &mut Context<Self>) {
        if self.crop_mode.is_some() && self.crop_mode != object {
            self.leave_crop_view(std::time::Duration::ZERO, cx);
        }
        self.studio.update(cx, |s, cx| {
            s.selected_object = object;
            s.also_selected.clear();
            if object.is_some() {
                s.selected_track = None;
            }
            cx.notify();
        });
    }

    fn toggle_selected(&self, object: Id, cx: &mut Context<Self>) {
        self.studio.update(cx, |s, cx| {
            s.toggle_selected(object);
            cx.notify();
        });
    }

    /// One command for several objects' layouts (a plain SetLayout for one).
    /// `layouts` are frames in canvas terms (as `frame_of` gives them); each is stored in its
    /// object's parent space. An empty moves its pivot by as much as its frame moved.
    fn set_layouts(&self, scene: Id, canvas: Id, layouts: Vec<(Id, Layout)>, label: &str, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(sc) = workspace.scene(scene) else { return };
        let mut commands: Vec<Command> = layouts
            .into_iter()
            .filter_map(|(object, frame)| {
                let l = sc.object(object)?;
                let world = if l.is_empty() {
                    let now = self.frame_of(sc, l, canvas)?;
                    let pivot = sc.world(object, canvas)?;
                    let (dx, dy) = (frame.x - now.x, frame.y - now.y);
                    Layout { x: pivot.x + dx, y: pivot.y + dy, ..pivot }
                } else {
                    frame
                };
                let layout = sc.local(object, canvas, &world)?;
                Some(Command::SetLayout { scene, object, canvas, layout })
            })
            .collect();
        match commands.len() {
            0 => {}
            1 => self.exec(commands.remove(0), cx),
            _ => self.exec(Command::Batch { label: label.into(), commands }, cx),
        }
    }

    fn canvas_id(&self, workspace: &Workspace) -> Id {
        self.active_canvas.filter(|f| workspace.canvas(*f).is_some()).unwrap_or(workspace.primary_canvas().id)
    }

    fn current_canvas<'a>(&self, workspace: &'a Workspace) -> &'a Canvas {
        workspace.canvas(self.canvas_id(workspace)).unwrap_or(workspace.primary_canvas())
    }

    /// Canvases shown on screen: the active one, or all of them side by side.
    fn visible_canvases(&self, workspace: &Workspace) -> Vec<Canvas> {
        if self.side_by_side && workspace.canvases.len() > 1 {
            workspace.canvases.clone()
        } else {
            vec![self.current_canvas(workspace).clone()]
        }
    }

    /// Canvas-space mapping for a canvas's stage: (origin x, origin y, scale) in window pixels.
    fn mapping(&self, workspace: &Workspace, canvas: Id) -> Option<(f32, f32, f32)> {
        self.placed(workspace, canvas, self.zoom, self.pan)
    }

    /// Where `canvas`'s picture is at `zoom` and `pan` (geometry::place): zoomed about the middle
    /// of every canvas when they're side by side, so they never overlap.
    fn placed(&self, workspace: &Workspace, canvas: Id, zoom: f32, pan: (f32, f32)) -> Option<(f32, f32, f32)> {
        let b = *self.stage_bounds.borrow().get(&canvas)?;
        let f = workspace.canvas(canvas)?;
        let several = self.visible_canvases(workspace).len() > 1;
        Some(place_in(b, (f.width as f32, f.height as f32), zoom, pan, several.then(|| self.stage_centre.get()).flatten()))
    }

    /// Zooms by `factor`, keeping the canvas point under `anchor` (a window point; `None`: the
    /// middle of the stage) where it is.
    fn zoom_by(&mut self, factor: f32, anchor: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let canvas = anchor.and_then(|a| self.stage_at(&workspace, a)).unwrap_or_else(|| self.canvas_id(&workspace));
        let Some(b) = self.stage_bounds.borrow().get(&canvas).copied() else { return };
        let anchor = anchor.unwrap_or(b.center());
        let Some((ox, oy, s)) = self.mapping(&workspace, canvas) else { return };
        let (ax, ay) = (f32::from(anchor.x), f32::from(anchor.y));
        let (px_, py_) = ((ax - ox) / s, (ay - oy) / s);
        let zoom = (self.zoom * factor).clamp(0.1, 16.0);
        // Where the canvas origin lands at the new zoom unpanned, then shift so the point stays.
        let Some((bx, by, s2)) = self.placed(&workspace, canvas, zoom, (0.0, 0.0)) else { return };
        self.zoom = zoom;
        self.pan = (ax - bx - px_ * s2, ay - by - py_ * s2);
        self.clamp_pan(&workspace);
        cx.notify();
    }

    /// Keeps the pan inside its bounds (geometry::clamp_pan): the canvases never leave the view.
    /// Side by side, they're kept in as one: the span of their stages and of their pictures.
    fn clamp_pan(&mut self, workspace: &Workspace) {
        let mut view: Option<(f32, f32, f32, f32)> = None;
        let mut shown: Option<(f32, f32, f32, f32)> = None;
        let grow = |a: Option<(f32, f32, f32, f32)>, b: (f32, f32, f32, f32)| {
            Some(a.map_or(b, |a| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))))
        };
        for f in self.visible_canvases(workspace) {
            let Some(b) = self.stage_bounds.borrow().get(&f.id).copied() else { continue };
            let Some((x, y, s)) = self.placed(workspace, f.id, self.zoom, (0.0, 0.0)) else { continue };
            let (bx, by) = (f32::from(b.origin.x), f32::from(b.origin.y));
            view = grow(view, (bx, by, bx + f32::from(b.size.width), by + f32::from(b.size.height)));
            shown = grow(shown, (x, y, x + f.width as f32 * s, y + f.height as f32 * s));
        }
        let (Some(v), Some(c)) = (view, shown) else { return };
        // geometry::clamp_pan takes the pictures centred in the view: allow for where they are
        let axis = |pan: f32, (v0, v1): (f32, f32), (c0, c1): (f32, f32)| {
            let off = (c0 - v0) - ((v1 - v0) - (c1 - c0)) / 2.0;
            geo::clamp_pan(pan + off, v1 - v0, c1 - c0) - off
        };
        self.pan = (axis(self.pan.0, (v.0, v.2), (c.0, c.2)), axis(self.pan.1, (v.1, v.3), (c.1, c.3)));
    }

    fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        cx.notify();
    }

    /// One canvas pixel to one screen point.
    fn zoom_to_actual(&mut self, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let canvas = self.canvas_id(&workspace);
        let Some((_, _, s)) = self.mapping(&workspace, canvas) else { return };
        self.zoom_by(1.0 / s, None, cx);
    }

    /// The current scale as a percentage (100: one canvas pixel per screen point).
    fn zoom_percent(&self, workspace: &Workspace) -> f32 {
        self.mapping(workspace, self.canvas_id(workspace)).map_or(100.0, |(_, _, s)| s * 100.0)
    }

    fn canvas_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // a sheet over the window: its scrolling is its own (the sheets block the mouse too)
        if self.sheet_open(cx) {
            return;
        }
        let delta = match ev.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(p) => (p.x * 20.0, p.y * 20.0),
        };
        if ev.modifiers.platform || ev.modifiers.control {
            // ⌘/Ctrl + scroll zooms at the pointer.
            self.zoom_by((delta.1 * 0.01).exp(), Some(ev.position), cx);
        } else {
            self.pan = (self.pan.0 + delta.0, self.pan.1 + delta.1);
            let workspace = self.studio.read(cx).workspace().clone();
            self.clamp_pan(&workspace);
            cx.notify();
        }
    }

    fn canvas_pinch(&mut self, ev: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.sheet_open(cx) {
            return;
        }
        self.zoom_by(1.0 + ev.delta, Some(ev.position), cx);
    }

    /// Whether a sheet is over the window (settings, a dialog, a picker, the palette).
    fn sheet_open(&self, cx: &App) -> bool {
        self.settings_open
            || self.onboarding.is_some()
            || self.palette.is_some()
            || self.add_object.is_some()
            || self.effect_sheet.is_some()
            || self.go_live_sheet.is_some()
            || self.quit_sheet.is_some()
            || self.packages.export.is_some()
            || self.packages.full_access.is_some()
            || self.packages.permission_ask.is_some()
            || self.source_picker.is_some()
            || self.library_sheet.is_some()
            || self.anchor_sheet.is_some()
            || self.canvas_sheet.is_some()
            || self.guest_sheet.is_some()
            || self.guests_ui.connect.is_some()
            || self.guests_ui.warning
            || self.outputs.read(cx).dialog_open()
            || self.cohost_window.read(cx).is_open()
            || self.cohost_window.read(cx).sheet().read(cx).is_open()
    }

    fn to_canvas(&self, workspace: &Workspace, canvas: Id, p: Point<Pixels>) -> Option<(f32, f32)> {
        let (ox, oy, s) = self.mapping(workspace, canvas)?;
        Some(((f32::from(p.x) - ox) / s, (f32::from(p.y) - oy) / s))
    }

    /// The visible canvas under the pointer: the one whose picture it's on (zoomed in side by
    /// side, a picture reaches past its own stage), else the one whose stage it's in.
    fn stage_at(&self, workspace: &Workspace, p: Point<Pixels>) -> Option<Id> {
        let shown = self.visible_canvases(workspace);
        let (x, y) = (f32::from(p.x), f32::from(p.y));
        let on_picture = shown.iter().find(|f| {
            self.mapping(workspace, f.id)
                .is_some_and(|(ox, oy, s)| x >= ox && y >= oy && x < ox + f.width as f32 * s && y < oy + f.height as f32 * s)
        });
        let bounds = self.stage_bounds.borrow();
        on_picture.or_else(|| shown.iter().find(|f| bounds.get(&f.id).is_some_and(|b| b.contains(&p)))).map(|f| f.id)
    }

    fn set_cue_scenes(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cue_scenes = on;
        if !on {
            // a transition looked at, or a T-bar mix, doesn't outlast Studio mode
            lightair_host::show::set_mix(None);
            self.studio_ui = Default::default();
        }
        self.program_monitor = on.then(Preview::attach);
        self.monitor_seen.set((0, 0, 0));
        self.apply_activity();
        if let Some(m) = &self.program_monitor {
            let f = self.studio.read(cx).workspace().primary_canvas().clone();
            m.set_size(Some((512, 512 * f.height / f.width.max(1))));
            // a monitor, not the stage: a moving picture draws 15 times a second at most
            m.set_rate(Some(15));
            // Lightair's own compositor draws the program here too, as on the stage and outputs
            #[cfg(any(target_os = "macos", windows))]
            m.compose_program();
        }
        self.sync_studio_preview(cx);
        self.apply_scope_aim(cx);
        cx.notify();
    }

    /// The Scopes panel is shown (or not): which picture it measures, with its link.
    fn aim_scopes(&mut self, aim: Option<(lightair_render::scopes::ScopeLink, scopes_panel::Source)>, cx: &mut Context<Self>) {
        self.scope_aim = aim;
        self.apply_scope_aim(cx);
    }

    /// Hands the Scopes panel's link to the preview it measures, and takes it from the rest.
    fn apply_scope_aim(&self, cx: &App) {
        use scopes_panel::Source;
        let stage = self.previews.get(&self.studio.read(cx).workspace().primary_canvas().id);
        let (on_monitor, on_stage) = match &self.scope_aim {
            Some((_, Source::Program)) if self.cue_scenes => (true, false),
            Some((_, Source::Program)) => (false, true),
            Some((_, Source::Preview)) => (false, self.cue_scenes),
            None => (false, false),
        };
        let link = self.scope_aim.as_ref().map(|(l, _)| l.clone());
        if let Some(m) = &self.program_monitor {
            m.set_scope_link(link.clone().filter(|_| on_monitor));
        }
        if let Some(s) = stage {
            s.set_scope_link(link.filter(|_| on_stage));
        }
    }

    /// Opens the Scopes panel on `source` (the monitors' and stage's menus).
    fn open_scopes(&mut self, source: scopes_panel::Source, cx: &mut Context<Self>) {
        if let Some(p) = &self.dock_panels {
            p.scopes.update(cx, |p, cx| p.set_source(source, cx));
        }
        self.show_panel("scopes", cx);
    }

    /// In Studio mode the primary stage shows the selected scene rather than Program.
    fn sync_studio_preview(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let canvas = studio.workspace().primary_canvas().id;
        let Some(preview) = self.previews.get(&canvas) else { return };
        let want = studio.selected_scene.filter(|_| self.cue_scenes);
        // asked again only when the scene, the canvas or the workspace changed (rebuilds replace
        // the scene's picture), without waiting on the engine
        let key = (want, canvas, studio.workspace_changes());
        if self.studio_preview_asked == Some(key) {
            return;
        }
        self.studio_preview_asked = Some(key);
        let Some(scene) = want else {
            if preview.source().is_some() {
                preview.set_source(None);
            }
            return;
        };
        let (tx, rx) = futures_channel::oneshot::channel();
        studio.engine().post(move |s| {
            let _ = tx.send(s.reconciler.scene_source_ref(scene, canvas));
        });
        cx.spawn(async move |this, cx| {
            let Ok(next) = rx.await else { return };
            let _ = this.update(cx, |this, _| {
                // (a newer question replaced this one)
                if this.studio_preview_asked != Some(key) {
                    return;
                }
                // only when the scene's picture changed
                if let Some(preview) = this.previews.get(&canvas)
                    && preview.source() != next
                {
                    preview.set_source(next);
                }
            });
        })
        .detach();
    }

    /// A global shortcut was pressed (in any app).
    fn global_action(&mut self, action: crate::shortcuts::GlobalAction, window: &mut Window, cx: &mut Context<Self>) {
        use crate::shortcuts::GlobalAction as A;
        match action {
            // held on macOS (let go: `global_release`); on Windows, on and off
            A::PushToTalk(i) => {
                if let Some(source) = crate::shortcuts::push_to_talk_for(i) {
                    let held = cfg!(target_os = "macos") || !self.push_to_talk_on.contains(&source);
                    self.push_to_talk(source, held, cx);
                }
            }
            A::Expression(i) => {
                // an expression's key: that expression, or back to none if it's on already
                if let Some((source, expression)) = crate::shortcuts::expression_for(i) {
                    let workspace = self.studio.read(cx).workspace().clone();
                    if let Some(src) = workspace.sources.get(&source) {
                        let on = src.settings["expression"].as_str().unwrap_or("") == expression;
                        let mut settings = src.settings.clone();
                        settings["expression"] = json!(if on { "" } else { expression.as_str() });
                        self.exec(Command::SetSourceSettings { source, settings }, cx);
                    }
                }
            }
            A::QuickRecord => cx.defer(crate::quick::shortcut),
            A::PiAirStop => self.piair.kill_switch(),
            A::SkipSpeech => crate::voice::stop(false),
            A::TrackKey(i) => self.track_key_pressed(i, cx),
            A::Privacy => self.toggle_privacy(cx),
            A::Automation(i) => {
                if let Some(id) = crate::shortcuts::automation_for(i)
                    && let Err(e) = self.automations.run(&id, None, &[])
                {
                    tracing::warn!(%e, "hotkey automation");
                }
            }
            A::ToggleRecording => self.studio.update(cx, |s, cx| s.toggle_recording(cx)),
            A::ToggleLive => {
                if runtime().any_stream_running() {
                    self.studio.update(cx, |s, cx| s.end_stream(cx))
                } else {
                    self.studio.update(cx, |s, cx| s.go_live(cx))
                }
            }
            A::StartAll => {
                if !runtime().any_stream_running() {
                    self.studio.update(cx, |s, cx| s.go_live(cx))
                }
            }
            A::StopAll => self.studio.update(cx, |s, cx| s.end_stream(cx)),
            A::Destination(n) => {
                let id = self
                    .studio
                    .read(cx)
                    .workspace()
                    .outputs
                    .destinations
                    .get((n as usize).saturating_sub(1))
                    .map(|d| d.id);
                if let Some(id) = id {
                    let running = runtime().get(lightair_host::outputs::OutputKey::Stream(id)).state.is_running();
                    self.studio.update(cx, |s, cx| {
                        if running {
                            s.stop_destination(id, cx)
                        } else {
                            s.start_destination(id, cx)
                        }
                    })
                }
            }
            A::Take => self.take(cx),
            A::StudioTake => self.studio_take(cx),
            A::AddMarker => self.studio.update(cx, |s, cx| s.add_marker(cx)),
            A::SaveClip => self.studio.update(cx, |s, cx| s.save_clip(cx)),
            A::MuteMics => self.studio.update(cx, |s, cx| s.toggle_mics(cx)),
            A::FollowZoom => {
                lightair_host::pointer::toggle_follow();
                cx.notify();
            }
            A::Scene(n) => self.scene_shortcut(n.saturating_sub(1) as usize, window, cx),
        }
    }

    /// MIDI mappings: what devices sent (a control learned, or what it drives), a fader move's
    /// undo step closed when it stops, and what each control shows sent back to its device.
    fn poll_midi(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::midi_map::{MidiMap, MidiTarget};
        let maps = self.prefs.midi_maps.clone();
        self.midi.set_wanted(!maps.is_empty() || self.midi_learn);
        while let Some(m) = self.midi.next() {
            if self.midi_learn {
                // a release (0) can't be learned from: wait for the press or the move
                if m.value == 0 && m.kind == "note" {
                    continue;
                }
                self.midi_learn = false;
                let map = MidiMap { device: m.device.clone(), kind: m.kind.into(), channel: m.channel, number: m.number, target: MidiTarget::None };
                if !self.prefs.midi_maps.iter().any(|x| x.matches(&m)) {
                    self.prefs.midi_maps.push(map);
                    let _ = crate::prefs::save_to(&crate::prefs::path(), &self.prefs);
                }
                cx.notify();
                continue;
            }
            for map in maps.iter().filter(|x| x.matches(&m)) {
                let press = m.value > 0;
                match map.target {
                    MidiTarget::None => {}
                    MidiTarget::Volume { track } => {
                        let db = crate::mixer::pos_to_db(m.value as f32 / 127.0);
                        if self.midi_gesture.is_none() {
                            self.studio.update(cx, |s, _| s.begin_gesture());
                        }
                        self.midi_gesture = Some(Instant::now());
                        self.exec(Command::SetTrackVolume { track, volume_db: db }, cx);
                    }
                    MidiTarget::Mute { track } if press => {
                        let muted = self.studio.read(cx).workspace().track(track).is_some_and(|t| t.muted);
                        self.exec(Command::SetTrackMuted { track, muted: !muted }, cx);
                    }
                    MidiTarget::Scene { scene } if press => self.exec(Command::SetProgram { scene: Some(scene) }, cx),
                    MidiTarget::Pad { pad } if press => {
                        let studio = self.studio.read(cx);
                        if let Some(p) = studio.workspace().show.pads.iter().find(|p| p.id == pad).cloned() {
                            crate::show_panel::play_pad(studio, Some(&p));
                        }
                    }
                    MidiTarget::Action { action } if press => self.global_action(action, window, cx),
                    _ => {}
                }
            }
        }
        // a fader move ends when the control rests
        if self.midi_gesture.is_some_and(|t| t.elapsed() > std::time::Duration::from_millis(500)) {
            self.midi_gesture = None;
            self.studio.update(cx, |s, _| s.end_gesture());
            cx.notify();
        }
        // feedback: faders' places, mutes and the scene on air, as they change
        let workspace = self.studio.read(cx).workspace().clone();
        for (i, map) in maps.iter().enumerate() {
            let value = match map.target {
                MidiTarget::Volume { track } => workspace.track(track).map(|t| (crate::mixer::db_to_pos(t.volume_db) * 127.0).round() as u8),
                MidiTarget::Mute { track } => workspace.track(track).map(|t| if t.muted { 127 } else { 0 }),
                MidiTarget::Scene { scene } => Some(if workspace.program == Some(scene) { 127 } else { 0 }),
                _ => None,
            };
            let Some(v) = value else { continue };
            if self.midi_sent.get(&i) != Some(&v) && !map.device.is_empty() {
                self.midi.feedback(map, &map.device, v);
                self.midi_sent.insert(i, v);
            }
        }
    }

    /// Creates previews for new canvases and drops those of removed ones.
    fn sync_previews(&mut self, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        self.previews.retain(|id, _| workspace.canvas(*id).is_some());
        for f in &workspace.canvases {
            if self.previews.contains_key(&f.id) || !self.canvases_asked.insert(f.id) {
                continue;
            }
            // the engine's canvas asked without waiting; its preview made when the answer comes
            // (no answer yet: asked again at a later draw)
            let id = f.id;
            let (tx, rx) = futures_channel::oneshot::channel();
            self.studio.read(cx).engine().post(move |s| {
                let _ = tx.send(s.reconciler.canvas_ref(id));
            });
            cx.spawn(async move |this, cx| {
                let canvas = rx.await.ok().flatten();
                let _ = this.update(cx, |this, cx| {
                    this.canvases_asked.remove(&id);
                    let Some(canvas) = canvas else { return };
                    let workspace = this.studio.read(cx).workspace().clone();
                    let Some(f) = workspace.canvas(id) else { return };
                    if this.previews.contains_key(&id) {
                        return;
                    }
                    let preview = Preview::attach_canvas(canvas);
                    preview.set_rate(this.prefs.preview_fps);
                    // Lightair's own compositor draws the canvas's program, as it does its outputs
                    #[cfg(any(target_os = "macos", windows))]
                    if lightair_host::bridge::own() && !preview.compose_program() {
                        tracing::warn!(canvas = f.name, "the compositor didn't start: the canvas's preview stays empty");
                    }
                    #[cfg(not(any(target_os = "macos", windows)))]
                    let _ = f;
                    this.previews.insert(id, preview);
                    this.apply_activity();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Adds a vertical canvas with every object auto-reframed (one undo step).
    pub(super) fn add_vertical(&mut self, cx: &mut Context<Self>) {
        self.add_canvas(Canvas::vertical(), cx)
    }

    /// Adds a canvas with every object reframed into it (one undo step), and shows both.
    fn add_canvas(&mut self, to: Canvas, cx: &mut Context<Self>) {
        self.canvas_sheet = None;
        let workspace = self.studio.read(cx).workspace().clone();
        let from = workspace.primary_canvas().clone();
        let to_id = to.id;
        let label = format!("Add {} format", to.name.to_lowercase());
        let mut commands = vec![Command::AddCanvas { canvas: to.clone() }];
        for scene in &workspace.scenes {
            for object in &scene.objects {
                if let Some(l) = object.layouts.get(&from.id) {
                    let layout = crate::reframe::reframe(l, &from, &to);
                    commands.push(Command::SetLayout { scene: scene.id, object: object.id, canvas: to_id, layout });
                }
            }
        }
        self.exec(Command::Batch { label, commands }, cx);
        self.active_canvas = Some(to_id);
        self.side_by_side = true;
    }

    // ------------------------------------------------------------ canvas interaction
    fn canvas_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // a click outside the text being typed: done typing
        if self.canvas_text.is_some() {
            self.finish_canvas_text(true, window, cx);
        }
        window.focus(&self.focus, cx);
        if self.space_down {
            self.panning = Some((ev.position, self.pan));
            return;
        }
        self.add_menu = false;
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(canvas) = self.stage_at(&workspace, ev.position) else { return };
        self.active_canvas = Some(canvas);
        let studio = self.studio.read(cx);
        let (Some(scene_id), Some((x, y)), Some((_, _, s))) =
            (studio.selected_scene, self.to_canvas(&workspace, canvas, ev.position), self.mapping(&workspace, canvas))
        else {
            return;
        };
        let Some(scene) = workspace.scene(scene_id) else { return };

        // A handle of the selected object? (See `handle_at`.)
        // (the source's size first: the frame hugs the picture by it)
        let size = studio.selected_object.and_then(|id| scene.object(id)?.source).and_then(|i| self.source_px(i, cx));
        if let Some(sel) = studio.selected_object.and_then(|id| scene.object(id))
            && let Some(frame) = self.frame_of(scene, sel, canvas).filter(|_| !scene.locked(sel.id) && !sel.is_empty())
        {
            // The frame hugs the picture: handles sit on it, and a drag snaps the box to it.
            let l = &frame;
            let handle = self.handle_at(l, (x, y), s, ev.modifiers.alt, size.is_some());
            if handle == Some(Handle::Tilt) && ev.click_count == 2 {
                // Double-click the 3D knob: flat again.
                let stored = sel.layouts[&canvas];
                let layout = Layout { tilt_x: 0.0, tilt_y: 0.0, ..stored };
                self.exec(Command::SetLayout { scene: scene_id, object: sel.id, canvas, layout }, cx);
                return;
            }
            let mode = handle.and_then(|h| {
                Some(match h {
                    Handle::Gizmo(geo::Axis::Z) | Handle::Rotate => DragMode::Rotate,
                    Handle::Gizmo(a) => DragMode::TiltAxis(a),
                    Handle::Tilt => DragMode::Tilt,
                    Handle::Corner(c) => match (ev.modifiers.alt, size) {
                        (true, Some(sz)) => DragMode::Crop(c, sz),
                        _ => DragMode::Resize(c),
                    },
                    Handle::Edge(e) => DragMode::CropEdge(e, size?),
                    Handle::Pan => DragMode::CropPan(size?),
                })
            });
            if let Some(mode) = mode {
                // Cropping shows the whole picture, the cut-away part fading in as a ghost.
                if mode.is_crop() {
                    self.crop_epoch += 1;
                    if self.crop_leaving {
                        // Grabbed again while fading out: fade back in.
                        self.crop_leaving = false;
                        self.crop_preview_sent = None;
                    }
                    self.crop_mode = Some(sel.id);
                }
                self.grabs += 1;
                self.hover_handle = None;
                self.drag = Some(Drag {
                    scene: scene_id,
                    object: sel.id,
                    canvas,
                    mode,
                    start: (x, y),
                    layout: *l,
                    others: vec![],
                    moved: false,
                });
                self.studio.update(cx, |s, _| s.begin_gesture());
                return;
            }
        }
        // Topmost visible picture under the pointer (the deepest object: a child, not the empty
        // holding it). A selected empty is grabbed anywhere in the box round its objects. A locked
        // object isn't there for the pointer: the click goes to what's under it.
        let selected_empty = studio
            .selected_object
            .and_then(|id| scene.object(id))
            .filter(|l| l.is_empty() && !scene.locked(l.id))
            .filter(|l| self.frame_of(scene, l, canvas).is_some_and(|lo| geo::contains(&lo, (x, y))));
        let hit =
            selected_empty.or_else(|| {
                scene
                    .objects
                    .iter()
                    .rev()
                    .filter(|l| !l.is_empty() && !scene.locked(l.id))
                    .find(|l| self.is_under(scene, l, canvas, (x, y), studio.selection().contains(&l.id)))
            });
        // double-click a text object: type into it right there
        if ev.click_count == 2
            && let Some(object) = hit.filter(|o| !scene.locked(o.id))
            && let Some(src) = object.source.and_then(|i| workspace.sources.get(&i)).filter(|i| object_props::is_text(&i.kind))
        {
            let (object, source) = (object.id, src.id);
            self.select_object(Some(object), cx);
            self.start_canvas_text(object, source, canvas, window, cx);
            return;
        }
        let selection = studio.selection();
        match hit {
            // ⇧ or ⌘: add or studio_take away
            Some(object) if ev.modifiers.shift || ev.modifiers.platform => self.toggle_selected(object.id, cx),
            Some(object) => {
                let id = object.id;
                // Dragging one of several selected objects moves them all; otherwise select it.
                let in_selection = selection.contains(&id);
                if !scene.locked(object.id) {
                    let Some(layout) = self.frame_of(scene, object, canvas) else { return };
                    let others: Vec<(Id, Layout)> = if in_selection {
                        selection
                            .iter()
                            .filter(|o| **o != id)
                            .filter_map(|o| scene.object(*o).filter(|l| !scene.locked(l.id)))
                            // Not inside another moving object: it moves with that one.
                            .filter(|l| !selection.iter().any(|a| scene.is_under(l.id, *a)))
                            .filter_map(|l| self.frame_of(scene, l, canvas).map(|lo| (l.id, lo)))
                            .collect()
                    } else {
                        vec![]
                    };
                    let mode = DragMode::Move;
                    self.drag = Some(Drag {
                        scene: scene_id,
                        object: id,
                        canvas,
                        mode,
                        start: (x, y),
                        layout,
                        others,
                        moved: false,
                    });
                    self.studio.update(cx, |s, _| s.begin_gesture());
                }
                if in_selection {
                    // Keep the group; the grabbed object becomes the Inspector's.
                    self.studio.update(cx, |s, cx| {
                        if s.selected_object != Some(id) {
                            s.also_selected.retain(|l| *l != id);
                            if let Some(prev) = s.selected_object.replace(id) {
                                s.also_selected.insert(0, prev);
                            }
                        }
                        cx.notify();
                    });
                } else {
                    self.select_object(Some(id), cx);
                }
            }
            // Empty space: start a selection box (⇧ adds to the selection).
            None => {
                let adding = ev.modifiers.shift || ev.modifiers.platform;
                if !adding {
                    self.select_object(None, cx);
                }
                self.marquee = Some((canvas, (x, y), (x, y), adding));
            }
        }
    }

    fn canvas_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some((from, pan)) = self.panning {
            let d = ev.position - from;
            self.pan = (pan.0 + f32::from(d.x), pan.1 + f32::from(d.y));
            let workspace = self.studio.read(cx).workspace().clone();
            self.clamp_pan(&workspace);
            cx.notify();
            return;
        }
        if let Some((canvas, ..)) = self.marquee {
            let workspace = self.studio.read(cx).workspace().clone();
            if let Some(p) = self.to_canvas(&workspace, canvas, ev.position)
                && let Some((_, _, to, _)) = &mut self.marquee
            {
                *to = p;
                cx.notify();
            }
            return;
        }
        {
            let workspace = self.studio.read(cx).workspace().clone();
            let canvas = self.drag.as_ref().map(|d| d.canvas).unwrap_or_else(|| self.canvas_id(&workspace));
            self.pointer = self.to_canvas(&workspace, canvas, ev.position).map(|p| (canvas, p));
        }
        // The handle under the pointer (lit up, with a matching cursor) when nothing is dragged.
        if self.drag.is_none() {
            let workspace = self.studio.read(cx).workspace().clone();
            let canvas = self.canvas_id(&workspace);
            let studio = self.studio.read(cx);
            let hover = studio.selected_scene.and_then(|sid| workspace.scene(sid)).and_then(|scene| {
                let object = studio.selected_object.and_then(|id| scene.object(id)).filter(|l| !scene.locked(l.id))?;
                if object.is_empty() {
                    return None;
                }
                let frame = self.frame_of(scene, object, canvas)?;
                let (_, _, s) = self.mapping(&workspace, canvas)?;
                let p = self.pointer.map(|(_, p)| p)?;
                let has_size = object.source.is_some_and(|i| self.sizes.borrow().1.contains_key(&i));
                self.handle_at(&frame, p, s, ev.modifiers.alt, has_size)
            });
            let gizmo = match hover {
                Some(Handle::Gizmo(a)) => Some(a),
                _ => None,
            };
            if hover != self.hover_handle || gizmo != self.gizmo_hover {
                self.hover_handle = hover;
                self.gizmo_hover = gizmo;
                cx.notify();
            }
            return;
        }
        if let Some(d) = &mut self.drag {
            d.moved = true;
        }
        let Some(drag) = &self.drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let workspace = self.studio.read(cx).workspace().clone();
        let (Some((x, y)), Some((_, _, s))) =
            (self.to_canvas(&workspace, drag.canvas, ev.position), self.mapping(&workspace, drag.canvas))
        else {
            return;
        };
        let (dx, dy) = (x - drag.start.0, y - drag.start.1);
        let Some(f) = workspace.canvas(drag.canvas) else { return };
        let (cw, ch) = (f.width as f32, f.height as f32);
        let mut l = drag.layout;
        let mut guides = Guides::new();
        // A web page's box is its window: resizing it resizes the page (any shape), so the
        // picture stays one page pixel a canvas pixel instead of scaling.
        let web = self.web_source_of(&workspace, drag.scene, drag.object);
        match drag.mode {
            DragMode::Rotate => {
                let (cx_, cy_) = (l.x + l.width / 2.0, l.y + l.height / 2.0);
                let mut angle = (y - cy_).atan2(x - cx_).to_degrees() + 90.0;
                if ev.modifiers.shift {
                    angle = (angle / 15.0).round() * 15.0;
                }
                l.rotation = geo::normalise_degrees(angle);
            }
            DragMode::Crop(corner, size) => l = geo::crop(&l, corner, size, (dx, dy)),
            DragMode::CropEdge(edge, size) => l = geo::crop_edge(&l, edge, size, (dx, dy)),
            DragMode::CropPan(size) => l = geo::crop_pan(&l, size, (dx, dy)),
            DragMode::TiltAxis(axis) => {
                let k = 0.35 * s;
                let snap = |a: f32| if ev.modifiers.shift { (a / 15.0).round() * 15.0 } else { a };
                match axis {
                    geo::Axis::X => l.tilt_x = snap((drag.layout.tilt_x + dy * k).clamp(-75.0, 75.0)),
                    _ => l.tilt_y = snap((drag.layout.tilt_y - dx * k).clamp(-75.0, 75.0)),
                }
            }
            DragMode::Tilt => {
                // Drag right: the right side turns away; drag down: the bottom does. Screen
                // degrees per pixel; ⇧ snaps to 15°.
                let k = 0.35 * s;
                let snap = |a: f32| if ev.modifiers.shift { (a / 15.0).round() * 15.0 } else { a };
                l.tilt_y = snap((drag.layout.tilt_y - dx * k).clamp(-75.0, 75.0));
                l.tilt_x = snap((drag.layout.tilt_x + dy * k).clamp(-75.0, 75.0));
            }
            DragMode::Move => {
                l.x += dx;
                l.y += dy;
                if !ev.modifiers.platform {
                    // Snap edges and centre to the canvas edges and centre.
                    let thr = SNAP_PX / s;
                    let snap = |pos: f32, size: f32, extent: f32, guides: &mut Guides, vertical: bool| -> f32 {
                        for (offset, target) in [(0.0, 0.0), (size / 2.0, extent / 2.0), (size, extent)] {
                            for t in [0.0, extent / 2.0, extent] {
                                if (pos + offset - t).abs() < thr {
                                    guides.push((vertical, t));
                                    return t - offset;
                                }
                            }
                            let _ = target;
                        }
                        pos
                    };
                    l.x = snap(l.x, l.width, cw, &mut guides, true);
                    l.y = snap(l.y, l.height, ch, &mut guides, false);
                }
            }
            // In Fit the picture keeps its shape, so the frame does too (Stretch to distort).
            DragMode::Resize(corner) => {
                let keep = ev.modifiers.shift || (l.fit == lightair_model::Fit::Fit && web.is_none());
                l = geo::resize(&l, corner, (dx, dy), keep);
                if !ev.modifiers.platform {
                    // The dragged corner snaps to the canvas edges and centre lines (⌘: free).
                    let (snapped, lines) = geo::snap_resize(&l, corner, (cw, ch), SNAP_PX / s, keep);
                    l = snapped;
                    guides.extend(lines);
                }
            }
        }
        self.guides = guides;
        // The group follows the grabbed object (after snapping).
        let (mx, my) = (l.x - drag.layout.x, l.y - drag.layout.y);
        let mut layouts = vec![(drag.object, l)];
        layouts.extend(drag.others.iter().map(|(id, o)| (*id, Layout { x: o.x + mx, y: o.y + my, ..*o })));
        let (scene, canvas, resizing) = (drag.scene, drag.canvas, matches!(drag.mode, DragMode::Resize(_)));
        self.set_layouts(scene, canvas, layouts, "Move objects", cx);
        if resizing && let Some(source) = web {
            self.size_web_page(source, &l, cx);
        }
    }

    /// The web page source `object` shows, if it shows one.
    fn web_source_of(&self, workspace: &Workspace, scene: Id, object: Id) -> Option<Id> {
        let source = workspace.scene(scene)?.object(object)?.source?;
        workspace.sources.get(&source).filter(|i| object_props::is_web(&i.kind)).map(|i| i.id)
    }

    /// Sizes a web page to show at one page pixel a canvas pixel in `frame` (its box on the
    /// canvas, after cropping): the page is the box plus what's cropped away.
    fn size_web_page(&mut self, source: Id, frame: &Layout, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(i) = workspace.sources.get(&source) else { return };
        let c = frame.crop;
        let w = (frame.width.round() as i64 + (c.left + c.right) as i64).clamp(16, 7680);
        let h = (frame.height.round() as i64 + (c.top + c.bottom) as i64).clamp(16, 7680);
        if i.settings["width"].as_i64() == Some(w) && i.settings["height"].as_i64() == Some(h) {
            return;
        }
        let mut settings = if i.settings.is_object() { i.settings.clone() } else { serde_json::json!({}) };
        settings["width"] = serde_json::json!(w);
        settings["height"] = serde_json::json!(h);
        self.exec(Command::SetSourceSettings { source, settings }, cx);
    }

    fn canvas_up(&mut self, _: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.panning.take().is_some() {
            cx.notify();
            return;
        }
        if let Some((canvas, from, to, additive)) = self.marquee.take() {
            let moved = (from.0 - to.0).abs() > 2.0 || (from.1 - to.1).abs() > 2.0;
            self.studio.update(cx, |s, cx| {
                let p = s.workspace().clone();
                if let Some(scene) = s.selected_scene.and_then(|id| p.scene(id))
                    && moved
                {
                    let hit: Vec<Id> = scene
                        .objects
                        .iter()
                        .rev()
                        .filter(|l| !l.is_empty() && !scene.locked(l.id))
                        .filter(|l| {
                            scene
                                .world(l.id, canvas)
                                .is_some_and(|lo| scene.shown(l.id, canvas) && geo::touches(&lo, from, to))
                        })
                        .map(|l| l.id)
                        .collect();
                    let mut all = if additive { s.selection() } else { vec![] };
                    for id in hit {
                        if !all.contains(&id) {
                            all.push(id);
                        }
                    }
                    s.selected_object = all.first().copied();
                    s.also_selected = all.into_iter().skip(1).collect();
                }
                cx.notify();
            });
            return;
        }
        if let Some(drag) = self.drag.take() {
            self.guides.clear();
            if matches!(drag.mode, DragMode::Tilt) && !drag.moved {
                self.rotate_tool = !self.rotate_tool;
                self.gizmo_hover = None;
            }
            // A crop drag showed the whole picture: stay a moment (for another crop handle),
            // then fade back to the result.
            if drag.mode.is_crop() {
                self.leave_crop_view(CROP_LINGER, cx);
            }
            self.studio.update(cx, |s, cx| {
                s.end_gesture();
                cx.notify();
            });
        }
    }

    /// The handle of `l` (the selected object's frame) at canvas point `p`. One set does
    /// everything: corners resize (⌥ crops), edges crop, the top knob rotates, the bottom knob
    /// tilts in 3D (and opens the rotate gizmo), ⌥-drag inside pans a cropped picture.
    fn handle_at(&self, l: &Layout, (x, y): (f32, f32), s: f32, alt: bool, has_size: bool) -> Option<Handle> {
        let tol = HANDLE / s;
        let near = |(px_, py_): (f32, f32)| (x - px_).abs() <= tol && (y - py_).abs() <= tol;
        if self.rotate_tool {
            if let Some(axis) = geo::gizmo_hit(l, gizmo_radius(l, s), (x, y), GIZMO_TOL / s) {
                return Some(Handle::Gizmo(axis));
            }
            // With the gizmo on, the other handles are hidden; inside still moves.
            return near(geo::tilt_handle(l, ROTATE_OFFSET / s)).then_some(Handle::Tilt);
        }
        if near(geo::rotate_handle(l, ROTATE_OFFSET / s)) {
            return Some(Handle::Rotate);
        }
        if near(geo::tilt_handle(l, ROTATE_OFFSET / s)) {
            return Some(Handle::Tilt);
        }
        if let Some(c) = CORNERS.iter().find(|c| near(geo::corner(l, **c))) {
            return Some(Handle::Corner(*c));
        }
        if has_size {
            let (_, edges) = geo::crop_handles(l);
            if let Some((e, _)) = edges.iter().find(|(_, p)| near(*p)) {
                return Some(Handle::Edge(*e));
            }
            if alt && l.crop != lightair_model::Crop::default() && geo::contains(l, (x, y)) {
                return Some(Handle::Pan);
            }
        }
        None
    }

    /// Leaves crop view after `delay`: the ghost fades out, then the crop applies again. A crop
    /// drag in the meantime cancels it.
    fn leave_crop_view(&mut self, delay: std::time::Duration, cx: &mut Context<Self>) {
        if self.crop_mode.is_none() {
            return;
        }
        self.crop_epoch += 1;
        let epoch = self.crop_epoch;
        cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let fading = this.update(cx, |this, cx| {
                if this.crop_epoch != epoch || this.drag.as_ref().is_some_and(|d| d.mode.is_crop()) {
                    return false;
                }
                this.crop_leaving = true;
                let studio = this.studio.read(cx);
                let workspace = studio.workspace().clone();
                studio.engine().post(move |s| s.reconciler.fade_crop_preview(&workspace));
                cx.notify();
                true
            });
            if !matches!(fading, Ok(true)) {
                return;
            }
            cx.background_executor().timer(CROP_FADE).await;
            let _ = this.update(cx, |this, cx| {
                if this.crop_epoch == epoch && this.crop_leaving {
                    this.crop_mode = None;
                    this.crop_leaving = false;
                    this.sync_crop_preview(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The canvas's cursor: what a press would do here (or is doing).
    fn canvas_cursor(&self, workspace: &Workspace, cx: &App) -> CursorStyle {
        if self.panning.is_some() {
            return CursorStyle::ClosedHand;
        }
        if self.space_down {
            return CursorStyle::OpenHand;
        }
        let handle = match &self.drag {
            Some(d) if d.mode == DragMode::Move => return CursorStyle::ClosedHand,
            Some(d) => d.mode.handle(self.rotate_tool),
            None => self.hover_handle,
        };
        let rotation = {
            let studio = self.studio.read(cx);
            let canvas = self.canvas_id(workspace);
            studio
                .selected_scene
                .and_then(|id| workspace.scene(id))
                .and_then(|sc| studio.selected_object.and_then(|l| sc.world(l, canvas)))
                .map_or(0.0, |l| l.rotation)
        };
        let grabbing = self.drag.is_some();
        match handle {
            Some(Handle::Corner(c)) => resize_cursor(
                match c {
                    Corner::TopLeft | Corner::BottomRight => 45.0,
                    Corner::TopRight | Corner::BottomLeft => 135.0,
                } + rotation,
            ),
            Some(Handle::Edge(e)) => resize_cursor(
                match e {
                    geo::Edge::Left | geo::Edge::Right => 0.0,
                    geo::Edge::Top | geo::Edge::Bottom => 90.0,
                } + rotation,
            ),
            Some(_) if grabbing => CursorStyle::ClosedHand,
            Some(_) => CursorStyle::OpenHand,
            None => CursorStyle::Arrow,
        }
    }

    fn nudge(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let canvas = self.canvas_id(&workspace);
        let Some(scene_id) = studio.selected_scene else { return };
        let Some(scene) = workspace.scene(scene_id) else { return };
        let selection = studio.selection();
        let moved: Vec<(Id, Layout)> = selection
            .iter()
            .filter_map(|id| scene.object(*id).filter(|l| !scene.locked(l.id)))
            .filter(|l| !selection.iter().any(|a| scene.is_under(l.id, *a)))
            .filter_map(|l| {
                self.frame_of(scene, l, canvas).map(|lo| (l.id, Layout { x: lo.x + dx, y: lo.y + dy, ..lo }))
            })
            .collect();
        self.set_layouts(scene_id, canvas, moved, "Nudge objects", cx);
    }

    fn delete_selection(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let Some(scene) = studio.selected_scene else { return };
        let Some(sc) = studio.workspace().scene(scene) else { return };
        // A object inside another selected one goes with it.
        let selection = studio.selection();
        let mut commands: Vec<Command> = selection
            .iter()
            .filter(|l| !selection.iter().any(|a| sc.is_under(**l, *a)))
            .map(|object| Command::RemoveObject { scene, object: *object })
            .collect();
        match commands.len() {
            0 => {}
            1 => self.exec(commands.remove(0), cx),
            n => self.exec(Command::Batch { label: format!("Delete {n} objects"), commands }, cx),
        }
    }

    // ------------------------------------------------------------ adding things
    fn add_source_object(&mut self, name: &str, kind: &str, settings: serde_json::Value, size: (f32, f32), cx: &mut Context<Self>) {
        self.add_source_object_id(name, kind, settings, size, cx);
    }

    /// Adds a source and a object showing it to the selected scene: the source's id.
    fn add_source_object_id(
        &mut self,
        name: &str,
        kind: &str,
        settings: serde_json::Value,
        size: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Option<Id> {
        // a source with sound of its own (a web page) also gets a mixer track
        let sound = kind == lightair_host::web::KIND;
        self.add_placed_object(name, kind, settings, size, (0.5, 0.5), sound, cx)
    }

    /// `add_source_object_id`, put at `place` (across and down the room left: 0.5 centres it)
    /// and with a mixer track if it has `sound`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_placed_object(
        &mut self,
        name: &str,
        kind: &str,
        settings: serde_json::Value,
        size: (f32, f32),
        place: (f32, f32),
        sound: bool,
        cx: &mut Context<Self>,
    ) -> Option<Id> {
        self.add_menu = false;
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let scene = studio.selected_scene?;
        let (w, h) = size;
        let layouts: Vec<(Id, Layout)> = workspace
            .canvases
            .iter()
            .map(|f| {
                let s = (f.width as f32 / w).min(f.height as f32 / h).min(1.0);
                let (lw, lh) = (w * s, h * s);
                (f.id, Layout::boxed((f.width as f32 - lw) * place.0, (f.height as f32 - lh) * place.1, lw, lh))
            })
            .collect();
        let source = Source::new(name, kind, settings);
        let source_id = source.id;
        let object = Object::new(name, source.id, layouts);
        let object_id = object.id;
        let track = sound.then(|| lightair_model::Track::new(name, source_id));
        let mut commands = vec![Command::AddSource { source }, Command::AddObject { scene, object, index: None }];
        commands.extend(track.map(|track| Command::AddTrack { track, index: None }));
        let cmd = Command::Batch { label: format!("Add {name}"), commands };
        self.exec(cmd, cx);
        self.select_object(Some(object_id), cx);
        Some(source_id)
    }

    /// A camera object, set up with the camera defaults (Settings › Camera): with Beauty on by
    /// default, the source starts with the Beauty effect.
    fn add_camera(&mut self, label: &str, uid: &str, cx: &mut Context<Self>) {
        let defaults = self.prefs.camera;
        let source = self.add_source_object_id(label, lightair_model::kinds::CAMERA, defaults.settings(uid), (1280.0, 720.0), cx);
        if defaults.studio_on
            && let Some(source) = source
            && let Some(beauty) = lightair_model::catalog::def("studio.beauty")
        {
            let cmd = Command::AddSourceEffect { source, effect: beauty.create(), index: None };
            self.exec(cmd, cx);
        }
    }

    /// Another computer's picture and sound, over the network: a media source listening for SRT
    /// on a port of its own; the other computer sends there (its Outputs › Add › custom address).
    pub(super) fn add_link(&mut self, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let used: Vec<u64> = workspace.sources.values().filter_map(|s| s.settings["link_port"].as_u64()).collect();
        let port = (9100u64..9200).find(|p| !used.contains(p)).unwrap_or(9100);
        let settings = json!({
            "is_local_file": false,
            "input": format!("srt://0.0.0.0:{port}?mode=listener&latency=200000"),
            "input_format": "mpegts",
            "link_port": port,
            "restart_on_activate": false,
            "close_when_inactive": false,
            "reconnect_delay_sec": 1,
            "buffering_mb": 1,
            "hw_decode": true,
            "clear_on_media_end": false,
        });
        self.add_placed_object("From another computer", "ffmpeg_source", settings, (1920.0, 1080.0), (0.5, 0.5), true, cx);
    }

    fn add_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_menu = false;
        let paths =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path): Option<PathBuf> = paths.into_iter().next() else { return };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Image".into());
            let _ = this.update(cx, |this, cx| {
                this.add_source_object(&name, "image_source", json!({"file": path.to_string_lossy()}), (640.0, 360.0), cx)
            });
        })
        .detach();
    }

    /// Add Avatar: the avatar library to choose from, or a model file when it's empty (only the
    /// types Lightair loads can be chosen). It follows the face a camera sees ([`face_camera`]).
    pub(super) fn add_avatar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_avatar_library(None, window, cx);
    }

    /// The camera a new avatar follows: the camera the scenes already use, else the first one
    /// connected (never a virtual camera, nor an iPhone's or iPad's screen).
    pub(super) fn face_camera(&self, cx: &App) -> String {
        let workspace = self.studio.read(cx).workspace().clone();
        // (an iPhone's or iPad's screen is a "camera" too, without a face in it)
        let screens: Vec<String> = lightair_platform::devices::ios_screens().into_iter().map(|(_, uid)| uid).collect();
        let face_camera = move |uid: &str| !uid.is_empty() && !crate::studio::is_virtual_camera(uid) && !screens.iter().any(|s| s == uid);
        let in_use = workspace
            .sources
            .values()
            .filter(|i| i.kind == lightair_model::kinds::CAMERA)
            .filter_map(|i| i.settings["device"].as_str().map(str::to_string))
            .find(|d| face_camera(d));
        let connected: Vec<(String, String)> = self.connected.as_ref().map(|c| c.cameras.clone()).unwrap_or_default();
        // (Lightair's own virtual camera shows the program: never the face)
        in_use
            .or_else(|| connected.iter().find(|(id, name)| face_camera(id) && !name.to_lowercase().contains("virtual")).map(|(id, _)| id.clone()))
            .unwrap_or_default()
    }

    pub(super) fn add_text(&mut self, cx: &mut Context<Self>) {
        let settings = json!({
            "text": "Lightair",
            "font": {"face": crate::ui::TEXT_FACE, "size": 128, "flags": 1},
            "color1": "#FFFFFF",
            "color2": "#FFFFFF",
        });
        self.add_source_object("Text", "text_ft2_source_v2", settings, (720.0, 180.0), cx)
    }

    /// A 5-minute countdown that starts when its scene goes on air.
    fn add_timer(&mut self, cx: &mut Context<Self>) {
        let settings = json!({
            "mode": "countdown",
            "seconds": 300,
            "autostart": true,
            "font": {"face": crate::ui::TEXT_FACE, "size": 160, "flags": 1},
            "color1": "#FFFFFF",
            "color2": "#FFFFFF",
        });
        self.add_source_object("Countdown", lightair_host::timers::TIMER_KIND, settings, (560.0, 200.0), cx)
    }

    fn add_colour(&mut self, cx: &mut Context<Self>) {
        let settings = json!({"color": "#FF3B4A", "width": 400, "height": 400});
        self.add_source_object("Colour", "color_source_v3", settings, (400.0, 400.0), cx)
    }

    /// A video file object: plays when its scene goes on air, loops by default.
    fn add_video(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_menu = false;
        let paths =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path): Option<PathBuf> = paths.into_iter().next() else { return };
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Video".into());
            let settings = json!({
                "local_file": path.to_string_lossy(),
                "is_local_file": true,
                "looping": true,
                "restart_on_activate": true,
            });
            // (with a mixer track: its sound)
            let _ = this.update(cx, |this, cx| {
                this.add_placed_object(&name, "ffmpeg_source", settings, (1920.0, 1080.0), (0.5, 0.5), true, cx);
            });
        })
        .detach();
    }

    /// Imports an OBS scene collection (OBS keeps them in
    /// ~/Library/Application Support/obs-studio/basic/scenes) as one undo step.
    fn import_obs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path): Option<PathBuf> = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                this.studio.update(cx, |s, cx| s.import_obs(&path, cx));
            });
        })
        .detach();
    }

    /// Picks the stinger video (cut point defaults to halfway through a typical 1 s stinger).
    /// Picks a stinger video: the workspace's, or a scene's own (`scene`).
    fn choose_stinger(&mut self, scene: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        let paths =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path): Option<PathBuf> = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let workspace = this.studio.read(cx).workspace().clone();
                // the cut point it had (the scene's, else the show's)
                let had = scene.and_then(|s| workspace.scene(s)).and_then(|s| s.stinger.clone()).or(workspace.stinger.clone());
                let stinger = lightair_model::Stinger { path: path.to_string_lossy().into_owned(), cut_ms: had.map_or(500, |s| s.cut_ms) };
                match scene {
                    Some(scene) => this.exec(Command::SetSceneStinger { scene, stinger: Some(stinger) }, cx),
                    None => this.exec(Command::SetStinger { stinger: Some(stinger) }, cx),
                }
            });
        })
        .detach();
    }

    /// ⌘1–⌘9: the nth scene goes on air (or is selected, in Studio mode).
    fn scene_shortcut(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let scene = self.studio.read(cx).workspace().scenes.get(index).map(|s| s.id);
        if let Some(id) = scene {
            self.run_palette_action(palette::PaletteAction::Scene(id), window, cx);
        }
    }

    /// The preview under the UI (native_preview): made with the window, each canvas's preview
    /// showing in its layer, shown in the Live place only. Whether it's there.
    fn sync_native(&mut self, window: &Window) -> bool {
        if !crate::native_preview::on() {
            return false;
        }
        let mut native = self.native.borrow_mut();
        // GPUI remade its composition (a lost device): the visuals go with it
        #[cfg(windows)]
        if native.as_ref().is_some_and(|n| !n.current()) {
            *native = None;
            self.native_layers.clear();
        }
        if native.is_none() {
            *native = crate::native_preview::NativePreview::attach(window, tok::bg_app(), tok::bg_canvas_well());
        }
        if native.is_none() {
            return false;
        }
        drop(native);
        self.hand_previews();
        let mut native = self.native.borrow_mut();
        let Some(n) = native.as_mut() else { return false };
        n.restyle(tok::bg_app(), tok::bg_canvas_well());
        n.set_visible(self.place == Place::Live);
        n.show_player(self.place == Place::Editor);
        true
    }

    /// Each canvas's preview showing in the layer it belongs in: the main window's, or (the
    /// canvas in a window of its own, or full screen, once that window has its layer) that
    /// window's, with the main window's well hidden. Called as the main window draws, and by
    /// the other window as soon as its layer is made: by then the main window may be covered
    /// (full screen covers it at once) and not drawing, and the canvas would stay blank.
    pub(super) fn hand_previews(&mut self) {
        let mut native = self.native.borrow_mut();
        let Some(n) = native.as_mut() else { return };
        let out = self.canvas_out && self.canvas_native.borrow().is_some();
        if out != self.layers_out {
            self.layers_out = out;
            self.native_layers.clear();
            if out {
                n.place(None, &[]);
            }
        }
        let mut popped = self.canvas_native.borrow_mut();
        let target = match popped.as_mut() {
            Some(c) if out => c,
            _ => &mut *n,
        };
        for (id, preview) in &self.previews {
            if self.native_layers.insert(*id) {
                // in its own window or full screen: presented in a Metal layer (shown sooner and
                // steadier; full screen, straight to the display), as the virtual camera's
                // window is
                #[cfg(target_os = "macos")]
                let layer = if out { target.direct_picture(*id) } else { target.picture(*id) };
                #[cfg(not(target_os = "macos"))]
                let layer = target.picture(*id);
                preview.set_layer(Some(layer));
            }
        }
        let gone: Vec<Id> = self.native_layers.iter().copied().filter(|id| !self.previews.contains_key(id)).collect();
        for id in gone {
            self.native_layers.remove(&id);
            target.forget(id);
        }
    }

    /// The canvas goes back to the main window: its previews show in the main window's layer
    /// again, before the window they showed in closes (and its layer goes with it).
    fn canvas_home(&mut self) {
        self.canvas_out = false;
        if self.layers_out {
            self.layers_out = false;
            self.native_layers.clear();
            if let Some(n) = self.native.borrow_mut().as_mut() {
                for (id, preview) in &self.previews {
                    self.native_layers.insert(*id);
                    preview.set_layer(Some(n.picture(*id)));
                }
            }
        }
        self.canvas_native.borrow_mut().take();
        // a slot of its own for the next window: one closing (and drawn once more meanwhile)
        // never fills the next one's
        self.canvas_native = Default::default();
    }

    /// Something on screen moves without input: redrawn 30 times a second.
    fn moving(&self) -> bool {
        self.add_object_moving()
    }

    /// What the window shows that changes with time by itself: the seconds on the clocks while
    /// recording, live or taking, the take's countdown, End live's armed prompt (it disarms
    /// after 3 s) and the dragged files' badge (it goes after 0.4 s). Redrawn when it changes.
    fn timed(&self, cx: &App) -> Timed {
        let studio = self.studio.read(cx);
        let rec = runtime().recording();
        let recorded = match rec.state {
            OutputState::Active { since } | OutputState::Reconnecting { since } => Some(rec.recorded(since).as_secs()),
            _ => None,
        };
        let live = runtime().any_stream_running().then(|| runtime().stream_since().map(|t| t.elapsed().as_secs()));
        Timed {
            recording: (Some(std::mem::discriminant(&rec.state)), recorded, rec.paused),
            live,
            take: studio.studio_take_elapsed().map(|t| t.as_secs()),
            countdown: self.studio_take_countdown.map(|t| t.elapsed().as_secs()),
            armed: self.confirm_end.is_some_and(|t| t.elapsed().as_secs_f32() < 3.0),
            badge: self.file_drag.is_some_and(|(n, t)| n > 1 && t.elapsed() < std::time::Duration::from_millis(400)),
        }
    }

    /// The selected object's Inspector shows state that changes by itself (a video playing):
    /// redrawn at a pace (twice a second) while it does.
    fn paced(&self, _: &App) -> bool {
        self.ticking_now()
    }

    /// Frames drawn so far by the live pictures a region shows (it redraws when this changes).
    fn live_frames(&self, region: docking::Region) -> u64 {
        match region {
            // drawn under the UI: a new frame needn't redraw the panel
            docking::Region::Canvas if self.native.borrow().is_some() => 0,
            docking::Region::Canvas => self.previews.values().map(|p| p.frames()).sum(),
            docking::Region::Inspector => self.monitor_changes(),
            _ => 0,
        }
    }

    fn add_scene(&mut self, cx: &mut Context<Self>) {
        let n = self.studio.read(cx).workspace().scenes.len() + 1;
        let scene = Scene::new(format!("Scene {n}"));
        let id = scene.id;
        self.exec(Command::AddScene { scene, index: None }, cx);
        self.studio.update(cx, |s, cx| {
            s.select_scene(id);
            cx.notify();
        });
    }
}

// ================================================================= render
/// What the scene list showed last frame, so scenes added or removed since ease in or out.
#[derive(Default)]
struct SceneMotion {
    /// Every scene the show had (empty before the first frame: nothing animates in at launch).
    known: HashSet<Id>,
    /// The scenes listed, in order.
    last: Vec<(Id, SharedString)>,
    /// Folders folding (0) or unfolding (1), by name.
    folds: ui::motion::EasedMap<String>,
    added: ui::motion::EasedMap<Id>,
    /// Removed scenes shrinking away: (scene, the scene listed above it, name, how far shown).
    ghosts: Vec<(Id, Option<Id>, SharedString, ui::motion::Eased)>,
}

impl Render for StudioWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.main_window = Some(window.window_handle());
        ui::motion::drawn(0);
        // lightair:// links the system opened (install screens, adding a catalog)
        if crate::links::waiting() {
            self.handle_links(window, cx);
        }
        self.main_bounds = window.bounds();
        self.main_display = window.display(cx).map(|d| u64::from(d.id()));
        let native = self.sync_native(window);
        self.tick_add_object();
        self.watch_widget_folders(cx);
        self.ensure_dock(window, cx);
        self.ensure_editor_dock(window, cx);
        self.sync_crop_preview(cx);
        self.refresh_sizes(cx);
        self.sync_previews(cx);
        self.take_thumbnails(cx);
        self.sync_object_props(window, cx);
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();

        // (a panel's tab dragged out of this window goes to the floating window under it)
        let root = dock_windows::route_drags(self.menu_actions(div(), cx), cx.entity().downgrade())
            .relative()
            .key_context("Studio")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.undo(true, cx));
                } else {
                    this.studio.update(cx, |s, cx| s.undo(cx))
                }
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.undo(false, cx));
                } else {
                    this.studio.update(cx, |s, cx| s.redo(cx))
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteSelection, window, cx| {
                // Backspace in an empty text field reaches here (the field passes it on)
                if typing(window) {
                    return;
                }
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.delete_selected(cx));
                } else {
                    this.delete_selection(cx)
                }
            }))
            // in the Editor: the playhead a frame, a cut
            .on_action(cx.listener(|this, _: &NudgeLeft, window, cx| {
                if typing(window) {
                    return;
                }
                if this.place == Place::Editor {
                    let k = Keystroke::parse("left").unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.nudge(-1.0, 0.0, cx)
            }))
            .on_action(cx.listener(|this, _: &NudgeRight, window, cx| {
                if typing(window) {
                    return;
                }
                if this.place == Place::Editor {
                    let k = Keystroke::parse("right").unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.nudge(1.0, 0.0, cx)
            }))
            .on_action(cx.listener(|this, _: &NudgeUp, window, cx| {
                if typing(window) {
                    return;
                }
                if this.place == Place::Editor {
                    let k = Keystroke::parse("up").unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.nudge(0.0, -1.0, cx)
            }))
            .on_action(cx.listener(|this, _: &NudgeDown, window, cx| {
                if typing(window) {
                    return;
                }
                if this.place == Place::Editor {
                    let k = Keystroke::parse("down").unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.nudge(0.0, 1.0, cx)
            }))
            .on_action(cx.listener(|this, _: &Deselect, window, cx| {
                // a sheet over everything is closed first (the destination sheet may ask to save)
                if this.guests_escape(cx) {
                    return;
                }
                if this.guest_sheet.is_some() {
                    this.close_guest_sheet(cx);
                    return;
                }
                if this.canvas_sheet.is_some() {
                    this.close_canvas_sheet(cx);
                    return;
                }
                if this.outputs.read(cx).dialog_open() {
                    this.outputs.update(cx, |o, cx| o.escape(cx));
                    return;
                }
                if this.place == Place::Editor {
                    let k = Keystroke::parse("escape").unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                // Esc in a rename field cancels it; otherwise it leaves crop mode or the
                // rotate gizmo first.
                if this.renaming.is_some() {
                    this.finish_rename(false, window, cx);
                } else if typing(window) {
                    // Esc in any other text field leaves the field, not the selection
                    window.blur(cx);
                } else if this.crop_mode.is_some() && !this.crop_leaving {
                    this.leave_crop_view(std::time::Duration::ZERO, cx);
                } else if this.rotate_tool {
                    this.rotate_tool = false;
                    cx.notify();
                } else {
                    this.select_object(None, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RenameSelection, window, cx| {
                // Enter in a rename field reaches here too (the field passes it on): it
                // commits the new name rather than starting another rename.
                if this.renaming.is_some() {
                    this.finish_rename(true, window, cx);
                } else if window.context_stack().iter().any(|c| c.contains("Input")) {
                    // Enter in any other text field (Inspector, search…) is that field's.
                } else if this.crop_mode.is_some() && !this.crop_leaving {
                    this.leave_crop_view(std::time::Duration::ZERO, cx);
                } else {
                    this.rename_selection(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.toggle_settings(cx)))
            .on_action(cx.listener(|this, _: &OpenAudioSettings, _, cx| this.open_settings(settings::Page::Audio, cx)))
            .on_action(cx.listener(|this, _: &ConnectionsSettings, _, cx| this.open_settings(settings::Page::Connections, cx)))
            .on_action(cx.listener(|this, _: &VoicesSettings, _, cx| this.open_settings(settings::Page::Voices, cx)))
            .on_action(cx.listener(|this, _: &ToggleRotateTool, window, cx| {
                // a plain letter: while a text field has the keyboard it's typing, not the tool
                // (passed on, so the field gets it)
                if typing(window) {
                    cx.propagate();
                    return;
                }
                this.rotate_tool = !this.rotate_tool;
                this.gizmo_hover = None;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleMics, _, cx| this.studio.update(cx, |s, cx| s.toggle_mics(cx))))
            .on_action(cx.listener(|this, _: &GroupSelection, window, cx| this.group_selection(window, cx)))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.copy_picked(cx));
                } else {
                    this.copy_selection(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CutSelection, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.cut_picked(cx));
                } else {
                    this.cut_selection(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PasteObjects, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.paste_at(None, cx));
                } else {
                    this.paste_objects(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &DuplicateSelection, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.duplicate_picked(cx));
                } else {
                    this.duplicate_selection(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &BringToFront, _, cx| this.arrange("Bring to front", |_, n| n - 1, cx)))
            .on_action(cx.listener(|this, _: &SendToBack, _, cx| this.arrange("Send to back", |_, _| 0, cx)))
            .on_action(cx.listener(|this, _: &BringForward, _, cx| this.arrange("Bring forward", |i, _| i + 1, cx)))
            .on_action(cx.listener(|this, _: &SendBackward, _, cx| {
                this.arrange("Send backward", |i, _| i.saturating_sub(1), cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleObjectVisible, _, cx| this.toggle_selection_visible(cx)))
            .on_action(cx.listener(|this, _: &ToggleObjectLocked, _, cx| this.toggle_selection_locked(cx)))
            .on_action(cx.listener(|this, _: &MoveOutOfParent, _, cx| this.move_out_of_parent(cx)))
            .on_action(cx.listener(|this, _: &FillCanvas, _, cx| this.fill_canvas(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if this.place == Place::Editor {
                    let k = Keystroke::parse(crate::ui::key("cmd-=")).unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.zoom_by(1.25, None, cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if this.place == Place::Editor {
                    let k = Keystroke::parse(crate::ui::key("cmd--")).unwrap();
                    this.editor.update(cx, |e, cx| e.key(&k, cx));
                    return;
                }
                this.zoom_by(0.8, None, cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomToFit, _, cx| this.zoom_to_fit(cx)))
            .on_action(cx.listener(|this, _: &ZoomToActual, _, cx| this.zoom_to_actual(cx)))
            .on_action(cx.listener(|this, _: &ToggleCanvasFullscreen, window, cx| this.toggle_canvas_fullscreen(window, cx)))
            // Space held: dragging the canvas pans it.
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                // the Editor: space plays, and its tools' keys (unless a text field has the keys)
                if this.place == Place::Editor && !window.context_stack().iter().any(|c| c.contains("Input")) {
                    // (space plays: the Editor's keys are its commands', Settings › Shortcuts)
                    if this.editor.update(cx, |e, cx| e.key_down(&ev.keystroke, ev.is_held, cx)) {
                        cx.stop_propagation();
                        return;
                    }
                }
                if ev.keystroke.key == "space" && !ev.keystroke.modifiers.modified() && !this.space_down {
                    this.space_down = true;
                    cx.notify();
                }
            }))
            .capture_key_up(cx.listener(|this, ev: &KeyUpEvent, _, cx| {
                // the Editor: K let go ends its steps and slow motion
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.key_up(&ev.keystroke, cx));
                }
                if ev.keystroke.key == "space" && this.space_down {
                    this.space_down = false;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &SaveAsPrefab, _, cx| {
                if let Some(object) = this.studio.read(cx).selected_object {
                    this.save_prefab(object, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &UngroupSelection, _, cx| this.ungroup_selection(cx)))
            .on_action(cx.listener(|this, _: &CreateEmpty, window, cx| this.create_empty(None, window, cx)))
            .on_action(cx.listener(|this, _: &CreateEmptyChild, window, cx| {
                let parent = this.studio.read(cx).selected_object;
                this.create_empty(parent, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Scene1, w, cx| this.scene_shortcut(0, w, cx)))
            .on_action(cx.listener(|this, _: &Scene2, w, cx| this.scene_shortcut(1, w, cx)))
            .on_action(cx.listener(|this, _: &Scene3, w, cx| this.scene_shortcut(2, w, cx)))
            .on_action(cx.listener(|this, _: &Scene4, w, cx| this.scene_shortcut(3, w, cx)))
            .on_action(cx.listener(|this, _: &Scene5, w, cx| this.scene_shortcut(4, w, cx)))
            .on_action(cx.listener(|this, _: &Scene6, w, cx| this.scene_shortcut(5, w, cx)))
            .on_action(cx.listener(|this, _: &Scene7, w, cx| this.scene_shortcut(6, w, cx)))
            .on_action(cx.listener(|this, _: &Scene8, w, cx| this.scene_shortcut(7, w, cx)))
            .on_action(cx.listener(|this, _: &Scene9, w, cx| this.scene_shortcut(8, w, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if this.place == Place::Editor {
                    this.editor.update(cx, |e, cx| e.select_all(cx));
                    return;
                }
                this.studio.update(cx, |s, cx| {
                    let p = s.workspace().clone();
                    let objects: Vec<Id> = s
                        .selected_scene
                        .and_then(|id| p.scene(id))
                        .map(|scene| scene.objects.iter().rev().map(|l| l.id).collect())
                        .unwrap_or_default();
                    s.selected_object = objects.first().copied();
                    s.also_selected = objects.into_iter().skip(1).collect();
                    cx.notify();
                })
            }))
            .on_action(cx.listener(|this, _: &AddMarker, _, cx| {
                if this.studio.read(cx).is_recording() {
                    this.studio.update(cx, |s, cx| s.add_marker(cx))
                }
            }))
            .on_action(cx.listener(|this, _: &Take, window, cx| {
                // ⌘↩ in a single-line field reaches here: never a take by accident
                if this.cue_scenes && !typing(window) {
                    this.take(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SwapScenes, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.swap(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PreviewTransition, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.preview_transition(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &QuickTransition1, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.take_with(Some(0), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &QuickTransition2, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.take_with(Some(1), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &QuickTransition3, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.take_with(Some(2), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &QuickTransition4, window, cx| {
                if this.cue_scenes && !typing(window) {
                    this.take_with(Some(3), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &LayoutEdit, window, cx| this.switch_mode("Edit", window, cx)))
            .on_action(cx.listener(|this, _: &LayoutLive, window, cx| this.switch_mode("Live", window, cx)))
            .on_action(cx.listener(|this, _: &LayoutMinimal, window, cx| this.switch_mode("Minimal", window, cx)))
            .on_action(cx.listener(|this, _: &SaveLayoutMode, _, cx| this.save_layout_as_mode(cx)))
            .on_action(cx.listener(|this, _: &ShowLibrary, _, cx| this.show_place(Place::Library, cx)))
            .on_action(cx.listener(|this, _: &ShowLive, _, cx| this.show_place(Place::Live, cx)))
            .on_action(cx.listener(|this, _: &ShowEditor, _, cx| this.show_place(Place::Editor, cx)))
            // package files dropped anywhere are installed (shell/packages.rs)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.drop_on_window(paths.paths(), window, cx)))
            .size_full()
            .flex()
            .flex_col()
            // drawn under the UI with the preview when it's native
            .when(!native, |d| d.bg(tok::bg_app()))
            .text_color(tok::text())
            .text_size(px(13.))
            .child(self.title_bar(&workspace, f32::from(window.viewport_size().width), window.is_maximized(), cx))
            // Windows: the menu bar, under the title bar
            .when(cfg!(windows) && self.prefs.menu_row, |d| d.child(self.windows_menu_bar()))
            .child(match self.place {
                Place::Live => div().flex().flex_1().min_h_0().children(self.dock.clone()),
                Place::Library => div().flex().flex_1().min_h_0().child(div().flex().flex_1().min_w_0().child(self.library.clone())),
                Place::Editor => div().flex().flex_1().min_h_0().child(self.editor_view.clone()),
            })
            .child(self.status_bar(cx))
            // under every sheet and overlay
            .children(self.crash_note_overlay(cx))
            .children(self.widget_code_overlay(cx))
            .children(self.add_object_overlay(cx))
            .child(self.cohost_window.clone())
            .child(self.cohost_window.read(cx).sheet())
            .children(self.effect_catalog_overlay(cx))
            .children(self.source_picker_overlay(cx))
            .children(self.library_sheet_overlay(cx))
            .children(self.anchor_sheet_overlay(cx))
            .children(self.outputs.update(cx, |o, cx| o.dialog(cx)))
            .children(self.canvas_sheet_overlay(cx))
            .children(self.guest_sheet_overlay(cx))
            .children(self.guest_overlays(cx))
            .children(self.go_live_overlay(cx))
            .children(self.package_export_overlay(cx))
            .children(self.full_access_overlay(cx))
            .children(self.permission_ask_overlay(cx))
            .children(self.start_failure_overlay(cx))
            .children(self.plan_warning_overlay(cx))
            .children(self.quit_banner_overlay(cx))
            .children(self.quit_overlay(cx))
            .children({
                self.settings_arrived(window, cx);
                self.settings_overlay(cx)
            })
            // (over Settings too: it opens from Settings › Guests)
            .children(self.connect_cloudflare_overlay(cx))
            .children(self.onboarding_overlay(cx))
            .children(self.palette_overlay(cx))
            .children(self.studio_take_countdown_overlay())
            .children(self.studio_take_card(cx));
        // a sheet or overlay drawn here is still moving: draw again next frame (only then)
        if self.motion_frame.take() {
            window.request_animation_frame();
        }
        root
    }
}

/// What the window shows that changes with time by itself (`StudioWindow::timed`).
#[derive(Default, PartialEq)]
struct Timed {
    /// The recording's state, the seconds its clock shows, paused.
    recording: (Option<std::mem::Discriminant<OutputState>>, Option<u64>, bool),
    /// Live: the seconds its clock shows.
    live: Option<Option<u64>>,
    take: Option<u64>,
    countdown: Option<u64>,
    armed: bool,
    badge: bool,
}

/// "ctrl-1" as the platform shows it: "⌃1", "Alt+1".
fn key_label(key: &str) -> String {
    let (m, k) = key.split_once('-').unwrap_or(("", key));
    match (m, cfg!(windows)) {
        ("ctrl", false) => format!("⌃{k}"),
        ("alt", true) => format!("Alt+{k}"),
        ("alt", false) => format!("⌥{k}"),
        _ => format!("Ctrl+{k}"),
    }
}

impl StudioWindow {
    pub(crate) fn show_place(&mut self, place: Place, cx: &mut Context<Self>) {
        // a dock per place: the floating windows of the one leaving put away, the other's back
        self.swap_floating(dock_windows::DockPlace::of(self.place), dock_windows::DockPlace::of(place), cx);
        self.place = place;
        self.refresh_window_menu(cx);
        if place == Place::Editor {
            self.editor.update(cx, |e, cx| e.show(cx));
        }
        if place == Place::Library {
            self.library.update(cx, |l, cx| l.reload(cx));
        }
        // the canvas previews rest while they aren't seen
        self.apply_activity();
        cx.notify();
    }

    /// The previews (and the Studio monitor) draw while the Live place is shown in a window on
    /// screen; otherwise they rest. Only these: what an output, the virtual camera's or a
    /// projector's window needs is drawn by the compositor on its own say (`in_use`) and by their
    /// own previews.
    fn apply_activity(&self) {
        for p in self.previews.values() {
            p.set_active(self.awake && self.place == Place::Live);
        }
        if let Some(m) = &self.program_monitor {
            m.set_active(self.awake);
        }
    }

    /// Whether any window of the app is on screen, as the previews' activity follows it (another
    /// window may show the stage: the canvas full screen).
    fn sync_activity(&mut self, cx: &mut Context<Self>) {
        let awake = self.window_visible
            || cx
                .windows()
                .into_iter()
                // (Quick Record's pieces show nothing of Lightair's)
                .filter(|w| !crate::quick::is_piece(w.window_id()))
                .any(|w| w.update(cx, |_, window, _| window.is_visible()).unwrap_or(false));
        if awake != self.awake {
            self.awake = awake;
            self.apply_activity();
        }
    }

    /// Takes the Library's stills: a program preview, kept until it has drawn a few frames.
    fn take_thumbnails(&mut self, cx: &mut Context<Self>) {
        // (never what a privacy cut hides: the still waits for the cut's end)
        if self.privacy_on() {
            if let Some((_, waiting)) = self.thumbnail_shot.take() {
                self.studio.update(cx, |s, _| s.thumbnails.extend(waiting));
            }
            return;
        }
        let wanted = self.studio.update(cx, |s, _| std::mem::take(&mut s.thumbnails));
        if !wanted.is_empty() {
            let shot = self.thumbnail_shot.get_or_insert_with(|| {
                let preview = Preview::attach();
                // the still as the recording has it (Lightair's own compositor's, when it draws)
                #[cfg(any(target_os = "macos", windows))]
                preview.compose_program();
                (preview, Vec::new())
            });
            shot.1.extend(wanted);
        }
        let Some((preview, _)) = &self.thumbnail_shot else { return };
        if preview.frames() < 3 {
            return;
        }
        let Some((preview, requests)) = self.thumbnail_shot.take() else { return };
        let image = preview
            .latest_frame()
            .and_then(|f| lightair_preview::frame_rgba(&f, 480))
            .and_then(|(w, h, rgba)| image::RgbaImage::from_raw(w as u32, h as u32, rgba));
        let Some(image) = image else {
            tracing::warn!("no program frame for the Library's stills");
            return;
        };
        drop(preview);
        // written off this thread; the Library looks again once they're on disk
        let written = cx.background_executor().spawn(async move {
            for r in requests {
                if let Some(dir) = r.path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = image.save_with_format(&r.path, image::ImageFormat::Png) {
                    tracing::warn!(%e, path = %r.path.display(), "couldn't write a Library still");
                }
            }
        });
        cx.spawn(async move |this, cx| {
            written.await;
            let _ = this.update(cx, |this, cx| this.studio.update(cx, |s, _| s.library_version += 1));
        })
        .detach();
    }

    /// Opens another workspace in this window (saved first; not while recording or live).
    pub(crate) fn open_workspace(&mut self, dir: std::path::PathBuf, cx: &mut Context<Self>) {
        let old = self.studio.read(cx).workspace().primary_canvas().id;
        let result = self.studio.update(cx, |s, cx| s.switch_to(&dir, cx));
        // the assets kept are the old workspace's: looked at again
        self.refresh_assets();
        if let Err(e) = result {
            self.studio.update(cx, |s, _| s.issue = Some(e.into()));
            cx.notify();
            return;
        }
        // the main canvas's preview belongs to the new primary canvas now
        let new = self.studio.read(cx).workspace().primary_canvas().id;
        if let Some(p) = self.previews.remove(&old) {
            self.previews.retain(|_, _| false);
            self.previews.insert(new, p);
        }
        self.active_canvas = Some(new);
        self.crop_mode = None;
        self.crop_leaving = false;
        self.rotate_tool = false;
        self.renaming = None;
        self.source_picker = None;
        self.library_sheet = None;
        self.anchor_sheet = None;
        self.add_object = None;
        self.marquee = None;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.library.update(cx, |l, cx| l.reload(cx));
        cx.notify();
    }

    /// Makes a workspace called `name` and opens it.
    pub(crate) fn new_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.studio.read(cx).create_workspace(name) {
            Ok(dir) => {
                self.open_workspace(dir, cx);
                self.show_place(Place::Live, cx);
            }
            Err(e) => {
                self.studio.update(cx, |s, _| s.issue = Some(format!("Couldn't make the workspace: {e}").into()));
                cx.notify();
            }
        }
    }

    /// Adds the screen recording scenes (screen, screen + camera, split, camera) on backdrops,
    /// from the workspace's screen (a display capture is added if it has none) and camera.
    pub(crate) fn add_screen_layouts(&mut self, cx: &mut Context<Self>) {
        use lightair_model::kinds;
        let workspace = self.studio.read(cx).workspace().clone();
        let mut commands = Vec::new();
        let screen = match workspace.sources.values().find(|i| i.kind == kinds::SCREEN) {
            Some(i) => i.id,
            None => {
                let source = lightair_model::Source::new("Display", kinds::SCREEN, display_settings());
                let id = source.id;
                commands.push(Command::AddSource { source });
                id
            }
        };
        let camera = workspace.sources.values().find(|i| i.kind == kinds::CAMERA).map(|i| i.id);
        let (_, _, dw, dh) = lightair_platform::input::main_display();
        let sources = lightair_model::screen_layouts::Sources {
            screen,
            screen_aspect: if dh > 0.0 { dw / dh } else { 16.0 / 10.0 },
            camera,
            preset: 0,
        };
        let mut with = workspace.as_ref().clone();
        for c in &commands {
            let _ = c.apply(&mut with);
        }
        commands.extend(lightair_model::screen_layouts::scenes(&with, &sources));
        self.exec(Command::Batch { label: "Add screen recording scenes".into(), commands }, cx);
    }

    /// Starts a Studio studio_take after a 3-second countdown (again during it: cancels), or stops one.
    pub(crate) fn studio_take(&mut self, cx: &mut Context<Self>) {
        if self.studio.read(cx).is_taking() {
            self.studio.update(cx, |s, cx| s.toggle_studio_take(cx));
        } else if self.studio_take_countdown.take().is_none() {
            self.studio_take_countdown = Some(Instant::now());
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.studio_take_countdown.take().is_some() {
                        this.studio.update(cx, |s, cx| s.toggle_studio_take(cx));
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The countdown's number over the window.
    fn studio_take_countdown_overlay(&self) -> Option<AnyElement> {
        let started = self.studio_take_countdown?;
        let left = 3u64.saturating_sub(started.elapsed().as_secs()).max(1);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .size(px(160.))
                        .justify_center()
                        .rounded_full()
                        .bg(rgba(0x0000_00b0))
                        .child(div().text_size(px(64.)).font_weight(FontWeight::BOLD).text_color(rgb(0xFFFFFF)).child(left.to_string()))
                        .child(div().text_size(px(11.)).text_color(rgb(0xDDDDDD)).child("Record raw")))
                .into_any_element(),
        )
    }

    /// After a take: where it went.
    fn studio_take_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, id) = self.studio.read(cx).last_studio_take.clone()?;
        let _ = id;
        Some(
            div()
                .absolute()
                .right(px(16.))
                .bottom(px(40.))
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(12.))
                .bg(tok::bg_panel())
                .border_1()
                .border_color(tok::border_strong())
                .shadow_lg()
                .child(ui::icon("circle-check").size(px(18.)).text_color(tok::ok()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().font_weight(FontWeight::MEDIUM).child("Raw recording saved"))
                        .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(match self.guests_still_coming(cx) {
                            // guests' own recordings, still on their way
                            Some(coming) => format!("{coming} · their pages must stay open"),
                            None => "Everything on air, each track's sound and the pointer, in the Library".into(),
                        })),
                )
                // guests' recordings still coming: what's still coming from whom
                .when(self.guests_still_coming(cx).is_some(), |d| {
                    d.child(Button::new("take-card-guests").label("Guests' recordings").small().ghost().on_click(cx.listener(
                        |this, _, _, cx| this.open_guest_recordings(cx),
                    )))
                })
                .child(Button::new("take-card-library").label("Show").small().outline().on_click(cx.listener(|this, _, _, cx| {
                    this.studio.update(cx, |s, _| s.last_studio_take = None);
                    this.show_place(Place::Library, cx);
                })))
                .child(ui::icon_button("take-card-close", "x", tok::text_tertiary()).on_click(cx.listener(|this, _, _, cx| {
                    this.studio.update(cx, |s, _| s.last_studio_take = None);
                    cx.notify();
                })))
            .into_any_element(),
        )
    }

    /// The record button: starts what the mode says, stops whatever is recording.
    pub(crate) fn record_click(&mut self, cx: &mut Context<Self>) {
        // stopping with guests' recordings still coming: warned once
        if self.guests_stop_check(cx) {
            return;
        }
        let busy = {
            let s = self.studio.read(cx);
            s.is_taking() || s.is_recording()
        };
        if self.studio_take_countdown.is_some() || self.studio.read(cx).is_taking() {
            self.studio_take(cx);
        } else if busy {
            self.studio.update(cx, |s, cx| s.toggle_recording(cx));
        } else {
            // what Record records: the show, or raw (the workspace's recording settings)
            match self.studio.read(cx).workspace().outputs.recording.raw {
                false => self.studio.update(cx, |s, cx| s.toggle_recording(cx)),
                true => self.studio_take(cx),
            }
        }
    }

    /// `el` shown or hidden by width: it grows from nothing to its own width and fades in, or
    /// shrinks and fades away (`None` once gone), and a change in its own width (a label
    /// changing) eases too. `gap`: the gap the row puts before it, which grows and shrinks with
    /// it. `grow_first`: its first appearance grows too (else it starts at its width). `tall`:
    /// as high as the row. Its width is measured as drawn (it's drawn at its own width inside).
    /// Whether `revealed` has drawn `id` before (it may still be on its way out).
    pub(super) fn chip_seen(&self, id: &'static str) -> bool {
        self.widths.borrow().contains_key(id)
    }

    pub(super) fn revealed(
        &self,
        id: &'static str,
        show: bool,
        gap: f32,
        grow_first: bool,
        tall: bool,
        el: impl IntoElement,
    ) -> Option<AnyElement> {
        let now = Instant::now();
        let known = self.widths.borrow().get(id).copied();
        let eased = match known {
            Some(n) => Some(ui::motion::remembered(&id.into(), if show { n } else { 0.0 }, now)),
            None if show && grow_first => Some(ui::motion::remembered(&id.into(), 0.0, now)),
            None if show => None,
            None => return None,
        };
        if eased.is_some_and(|e| e.moving(now)) {
            self.motion_frame.set(true);
        }
        let width = eased.map(|e| e.value(now));
        if !show && width.is_some_and(|w| w < 0.5) {
            return None;
        }
        let t = match (width, known) {
            (Some(w), Some(n)) if n > 0.0 => (w / n).clamp(0.0, 1.0),
            (Some(_), _) => 0.0,
            _ => 1.0,
        };
        let widths = self.widths.clone();
        Some(
            div()
                .flex()
                .flex_none()
                // (clipped only while it changes: at rest what it holds may reach out of it)
                .when(!show || eased.is_some_and(|e| e.moving(now)), |d| d.overflow_hidden())
                .when(tall, |d| d.h_full())
                .when_some(width, |d, w| d.w(px(w)).mr(px(-gap * (1.0 - t))).opacity(t))
                .on_children_prepainted(move |bounds, window, _| {
                    let Some(first) = bounds.first() else { return };
                    let natural = f32::from(first.size.width);
                    let mut widths = widths.borrow_mut();
                    if widths.get(id).is_none_or(|w| (w - natural).abs() > 0.5) {
                        widths.insert(id, natural);
                        window.request_animation_frame();
                    }
                })
                .child(div().flex().flex_none().when(tall, |d| d.h_full()).child(el))
                .into_any_element(),
        )
    }

    /// [● Record | ⌄]: the record button, and the mode beside it.
    /// (`compact`: idle, just its symbol, the label in the tooltip.)
    fn record_control(
        &self,
        rec: &lightair_host::outputs::OutputStatus,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
        let studio = self.studio.read(cx);
        let clock = |t: u64| format!("{:02}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60);
        let raw = studio.workspace().outputs.recording.raw;
        // (symbol, label, tooltip)
        let (stop, label, tip): (bool, String, &str) = if let Some(t) = studio.studio_take_elapsed() {
            let time = clock(t.as_secs());
            (true, if studio.studio_take_paused() { format!("❚❚ {time}") } else { time }, "Stop the raw recording")
        } else if let Some(started) = self.studio_take_countdown {
            (true, format!("{}", 3u64.saturating_sub(started.elapsed().as_secs()).max(1)), "Cancel")
        } else {
            match rec.state {
                OutputState::Active { since } | OutputState::Reconnecting { since } => {
                    let time = clock(rec.recorded(since).as_secs());
                    (true, if rec.paused { format!("❚❚ {time}") } else { time }, "Stop recording")
                }
                OutputState::Starting | OutputState::Stopping => (true, "…".into(), ""),
                _ if studio.is_recording() => (true, "Audio".into(), "Stop recording"),
                _ => match raw {
                    false => (false, "Record".into(), if cfg!(windows) { "Record the show as it's on air: one video with the master's sound, and a sound file for each strip whose REC is lit (Ctrl+R)" } else { "Record the show as it's on air: one video with the master's sound, and a sound file for each strip whose REC is lit (⌘R)" }),
                    true => (false, "Record raw".into(), if cfg!(windows) { "Record for the Editor: everything on air, each on its own, picture only; each strip whose REC is lit and the master as sound files; the pointer, clicks and keys (Ctrl+R)" } else { "Record for the Editor: everything on air, each on its own, picture only; each strip whose REC is lit and the master as sound files; the pointer, clicks and keys (⌘R)" }),
                },
            }
        };
        let active = stop;
        // red and the stop square ease in as it records, out as it stops; the button's width
        // follows its label (`revealed`)
        let now = Instant::now();
        let on = ui::motion::remembered(&"record-on".into(), if active { 1.0 } else { 0.0 }, now);
        let t = on.value(now);
        let shown = !(compact && !stop);
        if on.moving(now) {
            self.motion_frame.set(true);
        }
        let symbol = div().flex_none().size(px(10.0 - t)).rounded(px(5.0 - 3.0 * t)).bg(ui::motion::mix_color(
            tok::live(),
            rgb(0xFFFFFF).into(),
            t,
        ));
        let me = cx.entity().downgrade();
        let main = div()
            .id("record")
            .flex()
            .items_center()
            .gap_1p5()
            .h_full()
            .pl_2p5()
            .pr_2()
            .rounded_l(px(7.))
            // (its right corners round as the mode menu beside it goes, while it records)
            .rounded_r(px(7. * t))
            .cursor_pointer()
            .when(t > 0.0, |d| d.bg(ui::motion::mix_color(tok::bg_panel(), tok::live(), t)).text_color(ui::motion::mix_color(tok::text(), rgb(0xFFFFFF).into(), t)))
            .when(t <= 0.0, |d| d.hover(|d| d.bg(tok::bg_selected())))
            .child(symbol)
            .when(shown, |d| {
                d.child(div().flex_none().whitespace_nowrap().text_size(px(13.)).when(active, |d| d.font_family(crate::ui::MONO)).child(label))
            })
            .when(!tip.is_empty(), |d| d.tooltip(move |w, cx| Tooltip::new(tip).build(w, cx)))
            .on_click(cx.listener(|this, _, _, cx| this.record_click(cx)));
        // guests' own recordings, while a show with guests records or they're still coming: the
        // overview opens from this menu (which stays while recording then)
        let guests = self.guest_recordings_count(cx);
        let guests_label = guests.map(|(here, n)| format!("Guests' recordings — {here} of {n} here"));
        let chevron = Button::new("record-mode")
            .icon(ui::icon("chevron-down"))
            .xsmall()
            .ghost()
            .disabled(active && guests.is_none())
            .tooltip(if active { "Guests' recordings" } else { "What Record records" })
            .dropdown_menu(move |menu, _, _| {
                // the mode is the workspace's (the mixer's REC buttons follow it)
                let pick = |to_raw: bool| {
                    let me = me.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                this.studio.update(cx, |s, cx| {
                                    let settings = lightair_model::RecordingSettings {
                                        raw: to_raw,
                                        ..s.workspace().outputs.recording.clone()
                                    };
                                    let _ = s.execute(Command::SetRecordingSettings { settings }, cx);
                                });
                                cx.notify();
                            });
                        }
                    }
                };
                let mut menu = menu
                    .min_w(px(260.))
                    .item(PopupMenuItem::new("Record").icon(ui::icon("circle")).checked(!raw).disabled(active).on_click(pick(false)))
                    .label("The show as it's on air, its sound inside")
                    .separator()
                    .item(PopupMenuItem::new("Record raw").icon(ui::icon("mouse-pointer-2")).checked(raw).disabled(active).on_click(pick(true)))
                    .label("Everything on air, each on its own, for the Editor");
                if let Some(label) = guests_label.clone() {
                    let me = me.clone();
                    menu = menu.separator().item(PopupMenuItem::new(label).icon(ui::icon("upload")).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.open_guest_recordings(cx));
                        }
                    }));
                }
                menu
            });
        div()
            .flex()
            .items_center()
            .h(px(30.))
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(ui::motion::mix_color(tok::border(), tok::live(), t))
            // (where it is: guests' recordings open under it)
            .child({
                let at = self.guests_ui.chip.clone();
                canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
            })
            .relative()
            .children(self.revealed("record-main", true, 0.0, false, true, main))
            // what Record records: only while it doesn't (it shrinks away as recording starts),
            // unless guests' recordings are part of the show
            .children(self.revealed(
                "record-mode",
                !active || guests.is_some(),
                0.0,
                false,
                true,
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .child(div().w(px(1.)).h(px(16.)).bg(tok::border()))
                    .child(div().px_0p5().child(chevron)),
            ))
            .into_any_element()
    }

    /// [Clip | Replay]: saving the last seconds, and playing the last clip on air, in one
    /// container like Record's.
    fn clip_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let studio = self.studio.read(cx);
        let ready = studio.clips_ready();
        let replay = studio.last_clip.is_some();
        let clip = ui::icon_button("clip", "clapperboard", if ready { tok::text() } else { tok::text_tertiary() })
            .size(px(28.))
            .rounded(px(6.))
            .tooltip(ui::tip(if ready { "Save the last seconds as a clip" } else { "Clip: turn on Clips in Outputs to save the last seconds" }))
            .when(ready, |d| d.on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.save_clip(cx)))));
        div()
            .flex()
            .items_center()
            .h(px(30.))
            .px_0p5()
            .gap_0p5()
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(tok::border())
            .child(clip)
            // the last clip's Replay grows in beside Clip
            .children(self.revealed(
                "replay-btn",
                replay,
                2.0,
                true,
                false,
                div().flex().items_center().gap_0p5().child(div().w(px(1.)).h(px(16.)).bg(tok::border())).child(
                    ui::icon_button("replay", "rewind", tok::text())
                        .size(px(28.))
                        .rounded(px(6.))
                        .tooltip(ui::tip("Play the last clip on the live scene"))
                        .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.replay_last_clip(cx)))),
                ),
            ))
            .into_any_element()
    }

    /// [camera | ⌄]: the virtual camera (Lightair as a camera in other apps). Off: the icon;
    /// on: lit, with a pulse dot; failed: the reason on hover, a click tries again. The ⌄ opens
    /// its panel (shell/vcam_panel): what it shows, the camera and its window.
    fn virtual_camera_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let studio = self.studio.read(cx);
        let state = studio.virtual_camera();
        let workspace = studio.workspace();
        let shown = workspace.outputs.virtual_camera.canvas.and_then(|c| workspace.canvas(c)).unwrap_or_else(|| workspace.primary_canvas());
        let canvas_name = shown.name.clone();
        let listed = studio.virtual_camera_name;
        let chosen_scene = workspace.outputs.virtual_camera.scene.and_then(|id| workspace.scene(id));
        // what it shows, said plainly: a scene, or the one on air (and on which canvas, if several)
        let mut shown_name = chosen_scene.map_or_else(|| "the scene on air".to_string(), |s| format!("“{}”", s.name));
        if workspace.canvases.len() > 1 {
            shown_name = format!("{shown_name} ({canvas_name})");
        }
        let on = matches!(state, OutputState::Active { .. });
        let busy = matches!(state, OutputState::Starting | OutputState::Stopping);
        let failed = match &state {
            OutputState::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let tip: SharedString = if on {
            format!("Virtual camera on, showing {shown_name}. In other apps, choose “{listed}”. Click to stop.").into()
        } else if busy {
            "Virtual camera starting…".into()
        } else if let Some(e) = failed.as_ref().filter(|e| e.as_str() == lightair_host::vcam::NOT_INSTALLED) {
            format!("Virtual camera: {e} Install it from the menu (⌄): Windows asks for an administrator's approval.").into()
        } else if let Some(e) = &failed {
            format!("Virtual camera: {e} Click to try again.").into()
        } else {
            "Start the virtual camera: Lightair as a camera in Zoom, Meet, FaceTime and other apps".into()
        };
        // green, the icon's colour and the camera's light ease in and out
        let now = Instant::now();
        let lit = ui::motion::remembered(&"vcam-on".into(), if on { 1.0 } else { 0.0 }, now);
        if lit.moving(now) {
            self.motion_frame.set(true);
        }
        let t = lit.value(now);
        let colour: Hsla = ui::motion::mix_color(
            if failed.is_some() {
                tok::warn()
            } else if busy {
                tok::text_tertiary()
            } else {
                tok::text()
            },
            rgb(0xFFFFFF).into(),
            t,
        );
        let main = div()
            .id("virtual-camera")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h_full()
            .w(px(32.))
            .rounded_l(px(7.))
            .cursor_pointer()
            .when(t > 0.0, |d| d.bg(ui::motion::mix_color(tok::bg_panel(), tok::ok(), t)))
            .when(t <= 0.0, |d| d.hover(|d| d.bg(tok::bg_selected())))
            .child(ui::icon("lightair-virtual-camera").size(px(16.)).text_color(colour))
            // on: a small dot, like a camera's light
            .when(t > 0.0, |d| d.child(div().absolute().top(px(5.)).right(px(5.)).size(px(5.)).rounded_full().bg(rgb(0xFFFFFF)).opacity(t)))
            .tooltip(ui::tip(tip))
            .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.toggle_virtual_camera(cx))));
        use gpui_kit::component::Selectable as _;
        let open = self.vcam.is_open();
        let chevron = Button::new("virtual-camera-menu")
            .icon(ui::icon("chevron-down"))
            .xsmall()
            .ghost()
            .selected(open)
            .tooltip("What it shows, and a window to share")
            .on_click(cx.listener(|this, _, _, cx| this.toggle_vcam_panel(cx)));
        let panel = self.vcam_panel(cx);
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(30.))
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(if on { tok::ok() } else { tok::border() })
            .child(main)
            .child(div().w(px(1.)).h(px(16.)).bg(tok::border()))
            .child(div().px_0p5().child(chevron))
            .children(panel)
            .into_any_element()
    }

    /// The workspace's name, as a menu of the workspaces to open, and New Workspace.
    fn workspace_picker(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
        let (me, current) = (cx.entity().downgrade(), self.studio.read(cx).workspace_dir());
        let button = Button::new("workspace-picker")
            .label(workspace.name.clone())
            .small()
            .ghost()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                // read when the menu opens: workspaces come and go
                for p in crate::library::list_workspaces(current.as_deref()) {
                    let (me, dir) = (me.clone(), p.dir.clone());
                    let open = current.as_ref() == Some(&p.dir);
                    menu = menu.item(PopupMenuItem::new(p.name).checked(open).on_click(move |_, _, cx| {
                        if !open && let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.open_workspace(dir.clone(), cx));
                        }
                    }));
                }
                let (new, library) = (me.clone(), me.clone());
                menu.separator()
                    .item(PopupMenuItem::new("New Workspace…").icon(ui::icon("plus")).on_click(move |_, window, cx| {
                        if let Some(me) = new.upgrade() {
                            me.update(cx, |this, cx| {
                                this.show_place(Place::Library, cx);
                                this.library.update(cx, |l, cx| l.start_new_workspace(window, cx));
                            });
                        }
                    }))
                    .item(PopupMenuItem::new("All Workspaces in the Library").icon(ui::icon("library")).on_click(move |_, _, cx| {
                        if let Some(me) = library.upgrade() {
                            me.update(cx, |this, cx| this.show_place(Place::Library, cx));
                        }
                    }))
            });
        // in a container like the switcher's
        div().min_w_0().p_0p5().rounded(px(8.)).bg(tok::bg_panel()).border_1().border_color(tok::border()).child(button)
    }

    /// Library · Live · Editor.
    fn place_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // the chosen place's background slides to it (once the tabs have been measured)
        let chosen = match self.place {
            Place::Library => 0,
            Place::Live => 1,
            Place::Editor => 2,
        };
        let now = std::time::Instant::now();
        let measured = *self.place_tabs.borrow();
        let pill = measured[chosen].map(|(x, w)| {
            let mut p = self.place_pill.borrow_mut();
            let (px_, pw) = match &mut *p {
                Some((ex, ew)) => (ex.toward(x, now), ew.toward(w, now)),
                none => {
                    *none = Some((ui::motion::Eased::new(x), ui::motion::Eased::new(w)));
                    (x, w)
                }
            };
            if p.is_some_and(|(ex, ew)| ex.moving(now) || ew.moving(now)) {
                self.motion_frame.set(true);
            }
            (px_, pw)
        });
        let tabs = self.place_tabs.clone();
        let tab = |id: &'static str, label: &'static str, place: Place, key: &'static str| {
            let on = self.place == place;
            div()
                .id(id)
                .px_2p5()
                .py_0p5()
                .rounded(px(6.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on && pill.is_none(), |d| d.bg(tok::bg_selected()))
                .when(on, |d| d.text_color(tok::text()).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.text_color(tok::text_secondary()))
                .hover(|d| d.text_color(tok::text()))
                .tooltip(move |w, cx| Tooltip::new(format!("{label} ({})", key_label(key))).build(w, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.show_place(place, cx)))
                .child(label)
        };
        div()
            .relative()
            .flex()
            .items_center()
            .gap_0p5()
            .p_0p5()
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(tok::border())
            .on_children_prepainted(move |bounds, _, _| {
                // each tab's place and width (the pill, the first child, left out)
                let tabs_b = bounds.get(1..).unwrap_or_default();
                let (Some(first), 3) = (tabs_b.first(), tabs_b.len()) else { return };
                let mut t = tabs.borrow_mut();
                for (k, b) in tabs_b.iter().enumerate() {
                    t[k] = Some((f32::from(b.origin.x - first.origin.x) + 2.0, f32::from(b.size.width)));
                }
            })
            .child(match pill {
                Some((x, w)) => div()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .left(px(x))
                    .w(px(w))
                    .rounded(px(6.))
                    .bg(tok::bg_selected()),
                None => div().absolute(),
            })
            .child(tab("place-library", "Library", Place::Library, PLACE_KEYS[0]))
            .child(tab("place-live", "Live", Place::Live, PLACE_KEYS[1]))
            .child(tab("place-editor", "Editor", Place::Editor, PLACE_KEYS[2]))
    }

    /// The title bar, laid out for the window's `width`: full; compact (the performance readout
    /// as its dot, Record as its symbol) when that doesn't fit beside the centred Library · Live
    /// · Editor; and narrow (the switcher in the row, not centred) when even that doesn't.
    fn title_bar(
        &self,
        workspace: &Workspace,
        width: f32,
        maximized: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editor = self.place == Place::Editor;
        let studio = self.studio.read(cx);
        let has_destination = workspace.outputs.destinations.iter().any(|d| d.enabled);

        let taking = studio.is_taking();
        let take_paused = studio.studio_take_paused();
        let rec_status = runtime().recording();
        let rec = rec_status.state.clone();
        let recording = matches!(rec, OutputState::Active { .. }) || taking;
        // what fits: each side's width, roughly, against half of what the switcher leaves
        let streaming_now = runtime().any_stream_running();
        // (the switcher: Library · Live · Editor, about 160 wide)
        let half = (width - 170.0) / 2.0;
        // Windows: Settings and the virtual camera sit on the left (the right has the window's
        // buttons), before the workspace
        let menu_button = cfg!(windows) && !self.prefs.menu_row;
        let moved_left = if cfg!(windows) { 28.0 + if editor { 0.0 } else { 64.0 } + 24.0 } else { 0.0 } + if menu_button { 40.0 } else { 0.0 };
        let left = TITLE_BAR_LEFT + moved_left + 7.5 * workspace.name.chars().count() as f32 + 40.0 + if streaming_now { 52.0 } else { 0.0 } + if editor { 160.0 } else { 0.0 };
        let right = |compact: bool| -> f32 {
            if editor {
                return 260.0;
            }
            // what's on the right, as wide as each is drawn (the frame rate is in the footer now)
            let live = if streaming_now { 130.0 } else { 76.0 };
            let tools = if recording && !taking { 84.0 } else { 0.0 };
            // "● Record ⌄" about 100 wide, just "● ⌄" 58; recording, its time shows too
            let record = if recording || taking { 160.0 } else if compact { 58.0 } else { 104.0 };
            // [shield Privacy | ⌄]
            let privacy = if self.privacy_on() { 150.0 } else if compact { 66.0 } else { 118.0 };
            // [Clip | Replay], and (not on Windows: they're on the left) [virtual camera | ⌄] and Settings
            let clips = if self.studio.read(cx).last_clip.is_some() { 66.0 } else { 36.0 };
            let settings_and_camera = if cfg!(windows) { 0.0 } else { 64.0 + 28.0 };
            let items = 4.0 + if tools > 0.0 { 1.0 } else { 0.0 } + if cfg!(windows) { 0.0 } else { 2.0 };
            // Safe mode, while plugins are off
            let safe = if crate::safe_mode::on() { safe_mode_button::WIDTH + 12.0 } else { 0.0 };
            // the gaps between them and before them, and the bar's own margin
            live + tools + record + privacy + clips + settings_and_camera + safe + 12.0 * items + 12.0 + window_controls_width()
        };
        let compact = left > half || right(false) > half;
        let narrow = left > half || right(true) > half;
        let record = self.record_control(&rec_status, compact, cx);
        let paused = if taking { take_paused } else { rec_status.paused };
        let recording_tools = {
            div()
                .flex()
                .items_center()
                .child(
                    ui::icon_button("rec-pause", if paused { "play" } else { "pause" }, tok::text_secondary())
                        .tooltip(move |w, cx| {
                            Tooltip::new(if paused { "Resume recording" } else { "Pause recording" }).build(w, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.pause_recording(cx)))),
                )
                .child(
                    ui::icon_button("rec-marker", "bookmark", tok::text_secondary())
                        .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Add marker (⌘M)").into_owned()).build(w, cx))
                        .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.add_marker(cx)))),
                )
                .when(!taking, |d| d.child(
                    ui::icon_button("rec-split", "split", tok::text_secondary())
                        .tooltip(|w, cx| Tooltip::new("Continue in a new file").build(w, cx))
                        .on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.split_recording(cx)))),
                ))
        };
        // Pause, marker and split grow in beside Record while it records, and shrink away after
        let recording_tools = self.revealed("rec-tools", recording && !taking, 12.0, true, false, recording_tools);

        let live_since = runtime().stream_since();
        let streaming = runtime().any_stream_running();
        let armed = self.confirm_end.is_some_and(|t| t.elapsed().as_secs_f32() < 3.0);
        let go_live = if streaming {
            let label = if armed {
                "Click again to end".to_string()
            } else {
                live_since.map(|t| format!("Live {}", elapsed(t))).unwrap_or_else(|| "Going live…".into())
            };
            Button::new("go-live").label(label).small().danger().h(px(30.)).rounded(px(8.)).on_click(cx.listener(|this, _, _, cx| {
                if !this.prefs.confirm_end_stream || this.confirm_end.is_some_and(|t| t.elapsed().as_secs_f32() < 3.0) {
                    this.confirm_end = None;
                    this.studio.update(cx, |s, cx| s.end_stream(cx));
                } else {
                    this.confirm_end = Some(Instant::now());
                    cx.notify();
                }
            }))
        } else {
            Button::new("go-live")
                .child(go_live_label())
                .accessibility_label("Go live")
                .small()
                .h(px(30.))
                .rounded(px(8.))
                .primary()
                .disabled(!has_destination)
                .tooltip(if has_destination {
                    "Start every enabled destination"
                } else {
                    "Add a destination in Outputs first"
                })
                .on_click(cx.listener(|this, _, _, cx| this.open_go_live(cx)))
        };

        // Windows: the bar moves the window (a double click maximises it), as a title bar does.
        // What's on it blocks that (`occlude`: Windows would take a click there for the title
        // bar's), so only its empty parts drag; the window's buttons sit beside it, not on it
        // (the first control area under the pointer is the one Windows hears about).
        let settings = ui::icon_button("open-settings", "settings", tok::text_secondary())
            .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Settings (⌘,)").into_owned()).build(w, cx))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)));
        let (mut settings_left, mut settings_right) = (None, None);
        if cfg!(windows) {
            settings_left = Some(settings);
        } else {
            settings_right = Some(settings);
        }
        let bar = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .pl(px(TITLE_BAR_LEFT))
            .pr_3()
            .gap_3()
            .window_control_area(WindowControlArea::Drag)
            // Windows: the menus (unless they're in a row under the bar), Settings, then the
            // virtual camera, then the workspace
            .when(menu_button, |d| d.child(div().flex_none().occlude().child(app_menu::menu_button())))
            .when_some(settings_left, |d, s| d.child(div().flex_none().occlude().child(s)))
            .when(cfg!(windows) && !editor, |d| d.child(div().flex_none().occlude().child(self.virtual_camera_control(cx))))
            .child(div().min_w_0().flex_shrink_1().overflow_hidden().occlude().child(self.workspace_picker(workspace, cx)))
            .when(narrow, |d| d.child(div().flex_none().occlude().child(self.place_switcher(cx))))
            // the Editor: its workspace beside the workspace
            .when(editor, |d| d.child(div().occlude().child(self.editor.update(cx, |e, cx| e.title_left(cx)))))
            .children(self.revealed(
                "live-badge",
                streaming,
                12.0,
                true,
                false,
                div()
                    .px_2()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(tok::live())
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child("LIVE"),
            ))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .occlude()
                    // the Editor: undo, redo and export here; what records and streams only while it does
                    .when(editor, |d| d.child(self.editor.update(cx, |e, cx| e.title_right(cx))))
                    // plugins are off (safe_mode.rs)
                    .when(!editor && crate::safe_mode::on(), |d| d.child(self.safe_mode_control(cx)))
                    .children((!editor || streaming).then(|| self.revealed("go-live-w", true, 0.0, false, false, go_live)).flatten())
                    .children(recording_tools)
                    // while projectors are open: their count and list
                    .when(!editor, |d| d.children(self.projectors_button(cx)))
                    .when(!editor, |d| d.child(self.privacy_control(compact, cx)))
                    .when(!editor || recording || taking, |d| d.child(record))
                    .when(!editor, |d| d.child(self.clip_control(cx)))
                    .when(!editor && !cfg!(windows), |d| d.child(self.virtual_camera_control(cx)))
                    .children(settings_right),
            );
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(44.))
            .border_b_1()
            .border_color(tok::border())
            .bg(tok::bg_app())
            .child(bar)
            .when(cfg!(windows), |d| d.child(window_controls(maximized)))
            // Library · Live · Editor, in the middle of the window whatever is either side
            // (over the bar, after it: on top, so it takes its clicks; in the row when the window
            // is too narrow for that)
            .when(!narrow, |d| {
                d.child(div().absolute().inset_0().flex().items_center().justify_center().child(div().occlude().child(self.place_switcher(cx))))
            })
    }

    /// The sources' sizes, asked for again every quarter second: without waiting (the engine
    /// may be busy), the last ones meanwhile, a redraw when they come.
    fn refresh_sizes(&self, cx: &mut Context<Self>) {
        let mut cache = self.sizes.borrow_mut();
        if cache.0.is_some_and(|t| t.elapsed().as_millis() <= 250) {
            return;
        }
        // (asked now: not again until this is a quarter second old)
        cache.0 = Some(Instant::now());
        drop(cache);
        let (tx, rx) = futures_channel::oneshot::channel();
        self.studio.read(cx).engine().post(move |s| {
            let _ = tx.send(s.reconciler.source_sizes());
        });
        cx.spawn(async move |this, cx| {
            let Ok(sizes) = rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                let noted = cant_read::noted(this.studio.read(cx).workspace());
                let unreadable = this.cant_read_seen.borrow().as_slice() != noted.as_slice();
                *this.cant_read_seen.borrow_mut() = noted;
                let changed = unreadable || this.sizes.borrow().1 != sizes;
                this.sizes.borrow_mut().1 = sizes;
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `source`'s pixel size for a press on the canvas: the last sizes asked for, else asked now
    /// (nothing redraws at rest, so the last ask can predate the picture) and kept.
    fn source_px(&self, source: Id, cx: &App) -> Option<(f32, f32)> {
        let known = self.sizes.borrow().1.get(&source).copied();
        let size = known.or_else(|| {
            let asked = self.studio.read(cx).engine().call(move |s| s.reconciler.source_size(source))?;
            self.sizes.borrow_mut().1.insert(source, asked);
            Some(asked)
        });
        size.map(|(w, h)| (w as f32, h as f32))
    }

    /// Where a object's picture actually is in a canvas: its box, narrowed to the picture in Fit
    /// mode. The frame, handles and dragging use this, so they stick to the source.
    /// In canvas terms (a child's layout is in its parent's space). An empty's frame is the box
    /// round what it holds (a small square at its pivot when it holds nothing).
    fn frame_of(&self, scene: &Scene, object: &Object, canvas: Id) -> Option<Layout> {
        let world = scene.world(object.id, canvas)?;
        if object.is_empty() {
            let frames: Vec<Layout> = scene
                .objects
                .iter()
                .filter(|l| !l.is_empty() && scene.is_under(l.id, object.id))
                .filter_map(|l| self.frame_of(scene, l, canvas))
                .collect();
            let bounds =
                frames.iter().map(geo::bounds).reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)));
            let bounds = bounds.map(|(x0, y0, x1, y1)| Layout::boxed(x0, y0, x1 - x0, y1 - y0));
            let (px_, py_) = (world.x, world.y);
            return Some(Layout {
                visible: world.visible && scene.shown(object.id, canvas),
                ..bounds.unwrap_or(Layout::boxed(px_ - 20.0, py_ - 20.0, 40.0, 40.0))
            });
        }
        let size = object.source.and_then(|i| self.sizes.borrow().1.get(&i).copied()).map(|(w, h)| (w as f32, h as f32));
        let mut frame = geo::content_rect(&world, size);
        frame.visible = scene.shown(object.id, canvas);
        Some(frame)
    }

    /// Whether `object`'s picture is under a point of the canvas, where it's drawn: a camera
    /// shrinking with a screen's zoom is picked where it's seen, and what it left uncovered isn't
    /// it. A selected one is grabbed anywhere in its frame too, which stays where it's placed.
    fn is_under(&self, scene: &Scene, object: &Object, canvas: Id, p: (f32, f32), selected: bool) -> bool {
        let Some(frame) = self.frame_of(scene, object, canvas).filter(|f| f.visible) else { return false };
        match lightair_host::show::shrunk(canvas, object.id) {
            Some(s) => geo::contains(&s.layout(&frame), p) || (selected && geo::contains(&frame, p)),
            None => geo::contains(&frame, p),
        }
    }

    /// Keeps the compositor showing the object being cropped whole (crop mode), or not.
    fn sync_crop_preview(&mut self, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let want = self
            .crop_mode
            .and_then(|object| studio.selected_scene.map(|scene| (scene, self.canvas_id(&workspace), object)));
        if want != self.crop_preview_sent {
            self.crop_preview_sent = want;
            studio.engine().post(move |s| s.reconciler.set_crop_preview(want, &workspace));
        }
    }

    fn toggle_add_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_add_object(window, cx);
    }

    /// A transition tile under the pointer plays its preview once (redrawn each frame while it
    /// plays; then it shows the still again while the pointer rests there).
    fn hover_transition(&mut self, i: usize, hovered: bool, cx: &mut Context<Self>) {
        if !hovered {
            if self.transition_hover.is_some_and(|(k, _)| k == i) {
                self.transition_hover = None;
                cx.notify();
            }
            return;
        }
        // (it plays by asking for frames while it's drawn playing: `transition_picker`)
        self.transition_hover = Some((i, Instant::now()));
        cx.notify();
    }

    /// How scenes change on air: a tile per kind, then its settings as rows (duration;
    /// direction for Slide and Wipe; the video and its cut point for Stinger).
    fn transition_picker(&self, workspace: &Workspace, scene: &Scene, cx: &mut Context<Self>) -> impl IntoElement {
        // this scene's own, or the default every switch uses (what the tiles below change); or,
        // with a scene picked under From, its rule for switching from that scene
        let own = scene.transition.is_some();
        let sid = scene.id;
        let from = self
            .transition_from
            .filter(|(s, f)| *s == sid && scene.transitions_from.contains_key(f))
            .map(|(_, f)| f);
        let base = scene.transition.unwrap_or(workspace.transition);
        let current = from.and_then(|f| scene.transitions_from.get(&f).copied()).unwrap_or(base);
        let set = move |settings: TransitionSettings| match from {
            Some(f) => Command::SetSceneTransitionFrom { scene: sid, from: f, transition: Some(settings) },
            None if own => Command::SetSceneTransition { scene: sid, transition: Some(settings) },
            None => Command::SetTransition { settings },
        };
        let scope = self.segmented(
            "tr-scope",
            vec![
                ("All scenes", Command::SetSceneTransition { scene: sid, transition: None }, !own && from.is_none()),
                // its own starts as a copy of the default
                ("This scene", Command::SetSceneTransition { scene: sid, transition: Some(base) }, own && from.is_none()),
            ],
            cx,
        );
        // From: a rule per scene it can come from (a dot marks the ones with their own)
        let mut from_row = div().flex().flex_wrap().gap_1();
        for (n, other) in workspace.scenes.iter().filter(|s| s.id != sid).enumerate() {
            let oid = other.id;
            let has = scene.transitions_from.contains_key(&oid);
            let on = from == Some(oid);
            from_row = from_row.child(
                div()
                    .id(("tr-from", n))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .h(px(22.))
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                    .min_w_0()
                    .when(has, |d| d.child(div().flex_none().size(px(5.)).rounded_full().bg(tok::accent_primary())))
                    .child(div().min_w_0().truncate().child(other.name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if on {
                            this.transition_from = None;
                        } else {
                            if !has {
                                this.exec(Command::SetSceneTransitionFrom { scene: sid, from: oid, transition: Some(base) }, cx);
                            }
                            this.transition_from = Some((sid, oid));
                        }
                        cx.notify();
                    })),
            );
        }
        let from_name = from.and_then(|f| workspace.scene(f)).map(|s| s.name.clone());
        // the kinds, as tiles
        let tile = |i: usize, kind: TransitionKind| {
            let on = current.kind == kind;
            let about = match kind {
                TransitionKind::Cut => "Switches at once",
                TransitionKind::Fade => "Crossfades to the new scene",
                TransitionKind::Move => "Objects in both scenes glide to their new place; the rest fade",
                TransitionKind::Slide => "The new scene pushes the old one out",
                TransitionKind::Wipe => "The new scene wipes across the old one",
                TransitionKind::Dip => "Fades through black",
                TransitionKind::Stinger => "A video plays over the switch",
                TransitionKind::Scene => "A scene plays over the switch (an animated graphic); the scenes swap halfway",
                TransitionKind::Look(_) => "One of the shared catalogue's",
            };
            // hovered: it plays (A, the switch, B, again); otherwise it shows the switch midway
            let playing = self
                .transition_hover
                .filter(|(k, since)| *k == i && since.elapsed().as_secs_f32() < TRANSITION_PLAY)
                .map(|(_, since)| {
                    // drawn again next frame while it plays
                    self.motion_frame.set(true);
                    let t = since.elapsed().as_secs_f32();
                ((t - 0.3) / 1.0).clamp(0.0, 1.0)
            });
            let cmd = set(TransitionSettings { kind, ..current });
            div()
                .id(("tr-kind", i))
                .flex()
                .flex_col()
                .gap_1()
                .p(px(3.))
                .pb_1()
                .rounded(px(8.))
                .border_1()
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()).border_color(tok::accent_primary()))
                .when(!on, |d| d.bg(tok::bg_app()).border_color(tok::border()).hover(|d| d.border_color(tok::border_strong())))
                .child(transition_preview(kind, current.direction, playing))
                .child(
                    div()
                        .text_center()
                        .text_size(px(11.))
                        .text_color(if on { tok::text() } else { tok::text_secondary() })
                        .child(kind.label()),
                )
                .tooltip(ui::tip(about))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.hover_transition(i, *hovered, cx)))
                .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx)))
        };
        let mut grid = div().grid().grid_cols(4).gap_1p5();
        for (i, k) in TransitionKind::ALL.iter().enumerate() {
            grid = grid.child(tile(i, *k));
        }
        // (a row coming in with the kind shows as the section grows to hold it)
        let row = |name: &'static str, control: AnyElement| {
            div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(28.))
                    .child(
                        div().w(px(72.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name),
                    )
                    .child(div().flex_1().min_w_0().flex().items_center().child(control))
        };
        let others = workspace.scenes.iter().filter(|s| s.id != sid && s.transition.is_some()).count();
        // (worth saying only when other scenes go their own way)
        let hint = (!own && others > 0).then(|| {
            format!("Except switching to the {others} scene{} with {} own", if others == 1 { "" } else { "s" }, if others == 1 { "its" } else { "their" })
        });
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(scope)
            .children(hint.map(|h| div().text_size(px(11.)).text_color(tok::text_tertiary()).child(h)));
        if workspace.scenes.len() > 1 {
            body = body.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().w(px(72.)).flex_none().pt(px(3.)).text_size(px(12.)).text_color(tok::text_secondary()).child("From"))
                    .child(div().flex_1().min_w_0().child(from_row)),
            );
        }
        if let (Some(f), Some(name)) = (from, from_name) {
            let remove = Command::SetSceneTransitionFrom { scene: sid, from: f, transition: None };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(format!("Switching here from {name}")),
                    )
                    .child(Button::new("tr-from-remove").flex_none().label("Remove").xsmall().ghost().on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.exec(remove.clone(), cx);
                            this.transition_from = None;
                        },
                    ))),
            );
        }
        body = body.child(grid);
        use gpui_kit::component::menu::DropdownMenu;
        // the rest of the shared catalogue (the Editor's transitions), by kind, in a menu; what's
        // picked from it names the button
        type Kinds = Vec<(&'static str, TransitionKind, Command)>;
        let looks: Vec<(&'static str, Kinds)> = lightair_model::TransitionLook::SECTIONS
            .iter()
            .map(|section| {
                let kinds = TransitionKind::looks()
                    .filter(|k| matches!(k, TransitionKind::Look(l) if l.section() == *section))
                    .map(|k| (k.label(), k, set(TransitionSettings { kind: k, ..current })))
                    .collect::<Vec<_>>();
                (*section, kinds)
            })
            .filter(|(_, kinds)| !kinds.is_empty())
            .collect();
        let picked_look = matches!(current.kind, TransitionKind::Look(_));
        let me = cx.entity().downgrade();
        let more = Button::new("tr-looks")
            .label(if picked_look { current.kind.label() } else { "More transitions" })
            .icon(ui::icon("blend"))
            .small()
            .when(picked_look, |b| b.primary())
            .when(!picked_look, |b| b.outline())
            .dropdown_caret(true)
            .w_full()
            .dropdown_menu(move |mut menu, _, _| {
                for (section, kinds) in &looks {
                    menu = menu.label(*section);
                    for (name, kind, cmd) in kinds {
                        let (me, cmd) = (me.clone(), cmd.clone());
                        menu = menu.item(PopupMenuItem::new(*name).checked(*kind == current.kind).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.exec(cmd.clone(), cx));
                        }));
                    }
                }
                menu
            });
        body = body.child(more);
        // duration (a cut has none)
        if current.kind != TransitionKind::Cut {
            let durations: Vec<(&'static str, Command, bool)> = [(300u32, "0.3 s"), (500, "0.5 s"), (800, "0.8 s"), (1200, "1.2 s")]
                .into_iter()
                .map(|(ms, label)| (label, set(TransitionSettings { duration_ms: ms, ..current }), current.duration_ms == ms))
                .collect();
            body = body.child(row("Duration", self.segmented("tr-duration", durations, cx).flex_1().into_any_element()));
        }
        if current.kind.directional() {
            let dirs: Vec<(&'static str, Command, bool)> = [(Direction::Left, "←"), (Direction::Right, "→"), (Direction::Up, "↑"), (Direction::Down, "↓")]
                .into_iter()
                .map(|(d, label)| (label, set(TransitionSettings { direction: d, ..current }), current.direction == d))
                .collect();
            body = body.child(row("Direction", self.segmented("tr-direction", dirs, cx).flex_1().into_any_element()));
        }
        // Scene: which scene plays over the switch (this scene's own, else the show's)
        if current.kind == TransitionKind::Scene {
            let mine = own || from.is_some();
            let chosen = if mine { scene.transition_scene.or(workspace.show.transition_scene) } else { workspace.show.transition_scene };
            let mut chips = div().min_w_0().flex().flex_wrap().gap_1();
            for (n, other) in workspace.scenes.iter().filter(|s| s.id != sid).enumerate() {
                let oid = other.id;
                let on = chosen == Some(oid);
                let cmd = if mine {
                    Command::SetSceneTransitionScene { scene: sid, transition_scene: Some(oid) }
                } else {
                    let mut show = workspace.show.clone();
                    show.transition_scene = Some(oid);
                    Command::SetShow { show, label: "Change the transition scene".into() }
                };
                chips = chips.child(
                    div()
                        .id(("tr-scene", n))
                        .px_2()
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                        .min_w_0()
                        .child(div().min_w_0().truncate().child(other.name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                );
            }
            body = body.child(row("Plays", chips.into_any_element()));
            if chosen.is_none() {
                body = body.child(
                    div()
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .child("Pick the scene to play over the switch: a video with alpha, an animated logo, a wipe. Until then it crossfades."),
                );
            }
        }
        // Stinger: its video, and when the scene changes underneath it
        if current.kind == TransitionKind::Stinger {
            // this scene's own video when it has its own transition (the show's until it picks one)
            let target = own.then_some(sid);
            let st = if own { scene.stinger.clone().or(workspace.stinger.clone()) } else { workspace.stinger.clone() };
            let shows_default = own && scene.stinger.is_none() && st.is_some();
            let name = st
                .as_ref()
                .and_then(|s| std::path::Path::new(&s.path).file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "Choose a video…".into());
            let name = if shows_default { format!("{name} (the show's)") } else { name };
            body = body.child(row(
                "Video",
                Button::new("stinger-file")
                    .label(name)
                    .icon(ui::icon("film"))
                    .small()
                    .outline()
                    .w_full()
                    .on_click(cx.listener(move |this, _, window, cx| this.choose_stinger(target, window, cx)))
                    .into_any_element(),
            ));
            if let Some(st) = st {
                let step = |delta: i64| {
                    let mut s = st.clone();
                    s.cut_ms = (s.cut_ms as i64 + delta).clamp(0, 10_000) as u32;
                    match target {
                        Some(scene) => Command::SetSceneStinger { scene, stinger: Some(s) },
                        None => Command::SetStinger { stinger: Some(s) },
                    }
                };
                let (earlier, later) = (step(-100), step(100));
                let stepper = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .p(px(2.))
                    .rounded(px(7.))
                    .bg(tok::bg_app())
                    .child(
                        ui::icon_button("stinger-earlier", "minus", tok::text_secondary())
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(earlier.clone(), cx))),
                    )
                    .child(div().w(px(56.)).text_center().text_size(px(12.)).font_family(crate::ui::MONO).child(format!("{:.1} s", st.cut_ms as f32 / 1000.0)))
                    .child(
                        ui::icon_button("stinger-later", "plus", tok::text_secondary())
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(later.clone(), cx))),
                    );
                body = body.child(row(
                    "Cut at",
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(stepper)
                        .child(ui::info("stinger-cut-info", "When the scene changes underneath the video: when it covers the picture."))
                        .into_any_element(),
                ));
            }
        }
        body
    }

    fn scenes_panel(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let selected = studio.selected_scene;
        let program = workspace.program;
        let shell = cx.entity().downgrade();
        // folders: each listed where its first scene is, its scenes under it
        enum Entry {
            Folder(String, Id, usize, bool),
            Scene(usize),
        }
        let now = std::time::Instant::now();
        let mut sm = self.scene_motion.borrow_mut();
        let sm = &mut *sm;
        let mut entries = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for (i, scene) in workspace.scenes.iter().enumerate() {
            if scene.folder.is_empty() {
                entries.push(Entry::Scene(i));
            } else if !seen.contains(&scene.folder.as_str()) {
                seen.push(&scene.folder);
                let members: Vec<usize> =
                    workspace.scenes.iter().enumerate().filter(|(_, s)| s.folder == scene.folder).map(|(n, _)| n).collect();
                let open = !self.collapsed_folders.contains(&scene.folder);
                let live = members.iter().any(|n| program == Some(workspace.scenes[*n].id));
                entries.push(Entry::Folder(scene.folder.clone(), scene.id, members.len(), live));
                // a folder still folding keeps its scenes, shown as far as it's open
                if sm.folds.toward(scene.folder.clone(), if open { 1.0 } else { 0.0 }, now) > 0.0 {
                    entries.extend(members.into_iter().map(Entry::Scene));
                }
            }
        }
        let overlays = workspace.show.overlays.clone();
        let renaming_folder = self.renaming.as_ref().and_then(|r| match r.target {
            RowTarget::RenameFolder(s) => Some(s),
            _ => None,
        });
        // scenes new to the show grow in; scenes removed shrink away where they were
        let known: std::collections::HashSet<Id> = workspace.scenes.iter().map(|s| s.id).collect();
        if !sm.known.is_empty() {
            for id in known.difference(&sm.known) {
                sm.added.jump(*id, 0.0);
                sm.added.toward(*id, 1.0, now);
            }
            let mut after = None;
            for (id, name) in &sm.last {
                if !known.contains(id) && !sm.ghosts.iter().any(|g| g.0 == *id) {
                    let mut shown = ui::motion::Eased::new(1.0).with(ui::motion::FAST, ui::motion::Curve::Out);
                    shown.toward(0.0, now);
                    sm.ghosts.push((*id, after, name.clone(), shown));
                }
                after = Some(*id);
            }
        }
        sm.known = known;
        sm.ghosts.retain(|g| g.3.moving(now));
        sm.added.retain(|_, e| e.moving(now));
        if sm.folds.moving(now) || sm.added.moving(now) || !sm.ghosts.is_empty() {
            self.motion_frame.set(true);
        }
        let folds = &sm.folds;
        let folder_header = |name: String, first: Id, count: usize, live: bool, n: usize, cx: &mut Context<Self>| {
            let open = !self.collapsed_folders.contains(&name);
            let turn = folds.get(&name).map_or(if open { 1.0 } else { 0.0 }, |e| e.value(now));
            let key = name.clone();
            let shell = shell.clone();
            div()
                .id(("scene-folder", n))
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.))
                .mx_2()
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|d| d.bg(tok::bg_raised()))
                .child(ui::disclosure(turn).size(px(12.)).text_color(tok::text_tertiary()))
                .child(ui::icon(if open { "folder-open" } else { "folder" }).size(px(13.)).text_color(tok::text_secondary()))
                .child(if renaming_folder == Some(first) {
                    self.row_label(RowTarget::RenameFolder(first), &name, tok::text()).into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tok::text_secondary())
                        .child(name.clone())
                        .into_any_element()
                })
                .when(live && !open, |d| d.child(div().size(px(6.)).rounded_full().bg(tok::live())))
                .child(div().text_size(px(10.)).text_color(tok::text_tertiary()).child(count.to_string()))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() == 2 {
                        this.start_rename(RowTarget::RenameFolder(first), &key, window, cx);
                        return;
                    }
                    if !this.collapsed_folders.remove(&key) {
                        this.collapsed_folders.insert(key.clone());
                    }
                    cx.notify();
                }))
                .context_menu(move |m, _, cx| menus::folder_menu(first, m, &shell, cx))
                .into_any_element()
        };
        let mut headers = Vec::new();
        for (n, e) in entries.iter().enumerate() {
            if let Entry::Folder(name, first, count, live) = e {
                headers.push((n, folder_header(name.clone(), *first, *count, *live, n, cx)));
            }
        }
        let mut headers = headers.into_iter().peekable();
        let shown: Vec<(usize, Option<usize>)> = entries
            .iter()
            .enumerate()
            .map(|(n, e)| (n, if let Entry::Scene(i) = e { Some(*i) } else { None }))
            .collect();
        let added = &sm.added;
        // Studio mode: a green ring marks the cued scene, as the red dot marks the one on air
        let ringing = self.cue_scenes;
        let row_of = |i: usize, scene: &std::sync::Arc<Scene>, cx: &mut Context<Self>| {
            let id = scene.id;
            let indented = !scene.folder.is_empty();
            // how far it's shown: its folder folding, or the scene just added
            let reveal = if indented { folds.get(&scene.folder).map_or(1.0, |e| e.value(now)) } else { 1.0 }
                * added.get(&id).map_or(1.0, |e| e.value(now));
            let overlay = overlays.contains(&id);
            let on_air = program == Some(id);
            let target = RowTarget::Scene(id);
            let dragged = DraggedRow { target, name: scene.name.clone().into(), icon: "layout-dashboard" };
            let name = scene.name.clone();
            div()
                .id(("scene", i))
                .relative()
                .flex()
                .items_center()
                .gap_2()
                .h(px(36. * reveal))
                // (shrinking, it takes the gap above it with it)
                .when(reveal < 1.0, |d| d.opacity(reveal).overflow_hidden().mt(px(-2. * (1.0 - reveal))))
                .mx_2()
                .px_3()
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected == Some(id), |d| d.bg(tok::bg_selected()))
                .when(ringing && selected == Some(id) && !on_air, |d| d.border_1().border_color(tok::ok()))
                .hover(|d| d.bg(tok::bg_raised()))
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() == 2 {
                        this.start_rename(target, &name, window, cx);
                        return;
                    }
                    let cue_scenes = this.cue_scenes;
                    this.studio.update(cx, |s, cx| {
                        s.select_scene(id);
                        if cue_scenes {
                            cx.notify();
                        } else {
                            let _ = s.execute(Command::SetProgram { scene: Some(id) }, cx);
                        }
                    })
                }))
                .on_drag(dragged, |row, _, _, cx| cx.new(|_| row.clone()))
                .drag_over::<DraggedRow>(|style, _, _, _| style.bg(tok::bg_selected()))
                .on_drop(cx.listener(move |this, row: &DraggedRow, _, cx| this.drop_row(row, target, i, cx)))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        this.studio.update(cx, |s, cx| {
                            s.select_scene(id);
                            cx.notify();
                        })
                    }),
                )
                .when(on_air, |d| {
                    d.child(div()
                            .absolute()
                            .left(px(0.))
                            .top(px(8.))
                            .bottom(px(8.))
                            .w(px(3.))
                            .rounded_full()
                            .bg(tok::live()))
                })
                .child(if self.renaming.as_ref().is_some_and(|r| r.target == RowTarget::MoveToFolder(id)) {
                    // naming the new folder this scene goes into
                    self.row_label(RowTarget::MoveToFolder(id), "New folder", tok::text())
                } else {
                    self.row_label(target, &scene.name, tok::text())
                })
                .when(on_air, |d| {
                    d.child(div().text_size(px(10.)).text_color(tok::live()).font_weight(FontWeight::SEMIBOLD).child("ON AIR"))
                })
                .when(i < 9, |d| {
                    d.child(
                        div()
                            .text_size(px(10.))
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_tertiary())
                            .child(crate::ui::keys_label(&format!("⌘{}", i + 1)).into_owned()),
                    )
                })
                .when(overlay, |d| {
                    d.child(
                        div()
                            .px_1()
                            .rounded(px(3.))
                            .text_size(px(9.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tok::accent_primary())
                            .border_1()
                            .border_color(tok::accent_primary())
                            .child("OVERLAY"),
                    )
                })
                .when(indented, |d| d.ml(px(22.)))
                .context_menu({
                    let shell = shell.clone();
                    move |m, window, cx| menus::scene_menu(id, m, &shell, window, cx)
                })
                .into_any_element()
        };
        let ghost = |name: &SharedString, shown: &ui::motion::Eased| {
            let f = shown.value(now);
            div()
                .flex()
                .items_center()
                .h(px(36. * f))
                .mt(px(-2. * (1.0 - f)))
                .opacity(f)
                .overflow_hidden()
                .mx_2()
                .px_3()
                .text_size(px(13.))
                .text_color(tok::text())
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.extend(sm.ghosts.iter().filter(|g| g.1.is_none()).map(|g| ghost(&g.2, &g.3)));
        let mut last = Vec::new();
        for (n, scene_index) in shown {
            match scene_index {
                Some(i) => {
                    let scene = &workspace.scenes[i];
                    rows.push(row_of(i, scene, cx));
                    last.push((scene.id, SharedString::from(scene.name.clone())));
                    rows.extend(sm.ghosts.iter().filter(|g| g.1 == Some(scene.id)).map(|g| ghost(&g.2, &g.3)));
                }
                None => {
                    if let Some((_, h)) = headers.next_if(|(k, _)| *k == n) {
                        rows.push(h);
                    }
                }
            }
        }
        sm.last = last;
        div().flex().flex_col().size_full().pt_1().child(
            div()
                .id("scenes-scroll")
                // a scene from Assets: added as a new scene
                .drag_over::<assets::DraggedAsset>(|s, _, _, _| s.bg(tok::bg_raised()))
                .on_drop(cx.listener(|this, a: &assets::DraggedAsset, _, cx| {
                    if a.0.kind == assets::AssetKind::Scene {
                        this.add_scene_asset(&a.0, cx);
                    }
                }))
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_0p5()
                .scroll_y("scenes-scroll")
                .children(rows)
                // Empty space below: its own menu.
                .child(
                    div()
                        .id("scenes-end")
                        .flex_1()
                        .min_h(px(24.))
                        .on_click(cx.listener(|this, _, _, cx| this.select_object(None, cx)))
                        .context_menu({
                            let shell = cx.entity().downgrade();
                            move |m, _, _| menus::scenes_blank_menu(m, &shell)
                        }),
                ),
        )
    }

    /// The canvas's floating controls, bottom right: side by side (with several canvases), zoom
    /// and safe areas.
    fn canvas_controls(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let divider = || div().w(px(1.)).h(px(16.)).mx_0p5().bg(tok::border_header());
        let mut bar = div()
            .id("canvas-controls")
            .absolute()
            .right(px(12.))
            .bottom(px(12.))
            .flex()
            .items_center()
            .gap_0p5()
            .p_1()
            .rounded(px(8.))
            .bg(tok::bg_header())
            .border_1()
            .border_color(tok::border_header())
            .shadow_md()
            // Clicks here are for the controls, not the canvas under them.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation());
        if workspace.canvases.len() > 1 {
            let now = Instant::now();
            let split = ui::motion::remembered(&"side-by-side-bg".into(), if self.side_by_side { 1.0 } else { 0.0 }, now);
            if split.moving(now) {
                self.motion_frame.set(true);
            }
            bar = bar
                .child(
                    ui::icon_button(
                        "side-by-side",
                        "columns-2",
                        if self.side_by_side { tok::text() } else { tok::text_secondary() },
                    )
                    .bg(tok::bg_selected().opacity(split.value(now)))
                    .tooltip(|w, cx| Tooltip::new("Every canvas side by side").build(w, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.side_by_side = !this.side_by_side;
                        cx.notify();
                    })),
                )
                .child(divider());
        }
        let shape = self.current_canvas(workspace).clone();
        let vertical = shape.height > shape.width;
        // Zoom: − 100% +, the number fits the canvas to the stage again.
        let percent = self.zoom_percent(workspace);
        let fitted = (self.zoom - 1.0).abs() < 0.001 && self.pan == (0.0, 0.0);
        let zoom = div()
            .flex()
            .items_center()
            .gap_0p5()
            .child(
                ui::icon_button("zoom-out", "minus", tok::text_secondary())
                    .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Zoom out (⌘−)").into_owned()).build(w, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(0.8, None, cx))),
            )
            .child(
                div()
                    .id("zoom-fit")
                    .min_w(px(46.))
                    .h(px(22.))
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(11.))
                    .font_family(crate::ui::MONO)
                    .text_color(if fitted { tok::text_secondary() } else { tok::text() })
                    .hover(|d| d.bg(tok::bg_raised()))
                    .child(format!("{percent:.0}%"))
                    .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Fit (⌘0) · double-click: 100% (⌥⌘0)").into_owned()).build(w, cx))
                    .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                        if ev.click_count() == 2 { this.zoom_to_actual(cx) } else { this.zoom_to_fit(cx) }
                    })),
            )
            .child(
                ui::icon_button("zoom-in", "plus", tok::text_secondary())
                    .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Zoom in (⌘=)").into_owned()).build(w, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_by(1.25, None, cx))),
            );
        let safe = if vertical { self.safe_vertical } else { self.safe_landscape };
        // the whole screen (its own window: the tab's right-click menu)
        let away = ui::icon_button("canvas-fullscreen", "fullscreen", tok::text_secondary())
            .tooltip(|w, cx| Tooltip::new(crate::ui::keys_label("Full screen: just the picture, as a projector on this display (⇧⌘F, Esc to leave)").into_owned()).build(w, cx))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_canvas_fullscreen(window, cx)));
        bar = bar.child(away).child(divider()).child(zoom).child(divider()).child(
            div()
                .id("safe-areas")
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(24.))
                .px_1p5()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.))
                .when(safe.is_some(), |d| d.bg(tok::bg_selected()))
                .hover(|d| d.bg(tok::bg_raised()))
                .child(ui::icon("lightair-safe-areas").size(px(14.)).text_color(tok::text_secondary()))
                // The icon alone until a profile is on; then its name.
                .children(safe.map(Profile::label))
                .tooltip(|w, cx| {
                    Tooltip::new("Where platforms draw their own buttons and captions (approximate)").build(w, cx)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = safe_areas::next(safe, shape.width, shape.height);
                    if vertical {
                        this.safe_vertical = next;
                    } else {
                        this.safe_landscape = next;
                    }
                    cx.notify();
                })),
        );
        bar
    }

    fn canvas_tabs(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.canvas_id(workspace);
        let mut bar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(36.))
            .px_3()
            .bg(tok::bg_header())
            .border_b_1()
            .border_color(tok::border_header());
        for (i, f) in workspace.canvases.iter().enumerate() {
            let id = f.id;
            let is_active = !self.side_by_side && id == active;
            let now = Instant::now();
            let sel = ui::motion::remembered(&("canvas-tab-bg", i).into(), if is_active { 1.0 } else { 0.0 }, now);
            if sel.moving(now) {
                self.motion_frame.set(true);
            }
            let (gw, gh) = if f.width >= f.height { (14.0, 9.0) } else { (8.0, 13.0) };
            bar = bar.child(
                div()
                    .id(("canvas-tab", i))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(26.))
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .hover(|d| d.bg(tok::bg_raised()))
                    .bg(tok::bg_selected().opacity(sel.value(now)))
                    .min_w_0()
                    .child(div().flex_none().w(px(gw)).h(px(gh)).rounded(px(2.)).border_1().border_color(tok::text_secondary()))
                    // its name, or the field renaming it (double-click, or Rename in its menu)
                    .child(match self.renaming.as_ref().filter(|r| r.target == RowTarget::Canvas(id)) {
                        Some(r) => div()
                            .w(px(140.))
                            .child(gpui_kit::component::input::Input::new(&r.input).xsmall())
                            .into_any_element(),
                        None => div()
                            .min_w_0()
                            .truncate()
                            .child(format!("{} {}×{}", f.name, f.width, f.height))
                            .into_any_element(),
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        this.active_canvas = Some(id);
                        this.side_by_side = false;
                        if e.click_count() == 2 {
                            let name = this.studio.read(cx).workspace().canvas(id).map(|c| c.name.clone()).unwrap_or_default();
                            this.start_rename(RowTarget::Canvas(id), &name, window, cx);
                        }
                        cx.notify();
                    }))
                    .context_menu({
                        let shell = cx.entity().downgrade();
                        let (name, removable) = (f.name.clone(), i > 0);
                        move |menu, _, _| {
                            let act = |f: fn(&mut StudioWindow, Id, &mut Window, &mut Context<StudioWindow>)| {
                                let shell = shell.clone();
                                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                    if let Some(shell) = shell.upgrade() {
                                        shell.update(cx, |this, cx| f(this, id, window, cx));
                                    }
                                }
                            };
                            let name = name.clone();
                            let menu = menu
                                .item(PopupMenuItem::new("Rename").icon(ui::icon("pencil")).on_click({
                                    let shell = shell.clone();
                                    move |_, window, cx| {
                                        if let Some(shell) = shell.upgrade() {
                                            shell.update(cx, |this, cx| this.start_rename(RowTarget::Canvas(id), &name, window, cx));
                                        }
                                    }
                                }))
                                .item(PopupMenuItem::new("Size and frame rate…").icon(ui::icon("proportions")).on_click(act(
                                    |this, id, window, cx| {
                                        this.open_settings(settings::Page::Canvases, cx);
                                        this.edit_canvas(id, window, cx);
                                    },
                                )));
                            if !removable {
                                return menu;
                            }
                            menu.separator().item(PopupMenuItem::new("Remove canvas").icon(ui::icon("trash")).on_click(act(
                                |this, id, _, cx| {
                                    if this.active_canvas == Some(id) {
                                        this.active_canvas = None;
                                    }
                                    this.exec(Command::RemoveCanvas { canvas: id }, cx);
                                },
                            )))
                        }
                    })
                    .when(i > 0, |d| {
                        d.child(
                            ui::icon_button(("canvas-remove", i), "x", tok::text_tertiary())
                                .flex_none()
                                .size(px(16.))
                                .tooltip(|w, cx| Tooltip::new("Remove this canvas (undo brings it back)").build(w, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if this.active_canvas == Some(id) {
                                        this.active_canvas = None;
                                    }
                                    this.exec(Command::RemoveCanvas { canvas: id }, cx);
                                })),
                        )
                    }),
            );
        }
        // + right after the tabs: another shape for every scene.
        let open = self.canvas_sheet.is_some();
        bar = bar.child(
            ui::icon_button("add-canvas", "plus", if open { tok::text() } else { tok::text_secondary() })
                .flex_none()
                .when(open, |d| d.bg(tok::bg_selected()))
                .tooltip(|w, cx| Tooltip::new("Add canvas (vertical, square, custom…)").build(w, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_canvas_sheet(window, cx))),
        );
        bar = bar.child(div().flex_1());
        let now = Instant::now();
        let cued = ui::motion::remembered(&"cue-btn-bg".into(), if self.cue_scenes { 1.0 } else { 0.0 }, now);
        if cued.moving(now) {
            self.motion_frame.set(true);
        }
        bar = bar.child(
            div()
                .id("studio-mode")
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(26.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .hover(|d| d.bg(tok::bg_raised()))
                .bg(tok::bg_selected().opacity(cued.value(now)))
                .child(ui::icon("lightair-cue").size(px(14.)).text_color(tok::text_secondary()))
                .child("Cue scenes")
                .tooltip(|w, cx| {
                    Tooltip::new(crate::ui::keys_label("Edit the next scene without viewers seeing it, then Take it live (⌘↩)").into_owned()).build(w, cx)
                })
                .on_click(cx.listener(|this, _, _, cx| this.set_cue_scenes(!this.cue_scenes, cx))),
        );
        div().w_full().child(bar)
    }

    /// One canvas's stage: live preview plus selection overlay and guides.
    fn stage(&self, workspace: &Workspace, shown: &Canvas, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let bounds_map = self.stage_bounds.clone();
        let fid = shown.id;
        let native = if self.canvas_out { self.canvas_native.borrow().is_some() } else { self.native.borrow().is_some() };
        // drawn under the UI (native_preview): only whether it has started is needed here, and
        // asking for a frame would have the preview read every frame back
        let frame = match self.previews.get(&fid) {
            Some(p) if native => (p.frames() > 0).then_some(None),
            Some(p) => p.latest_frame().map(Some),
            None => None,
        };
        let editing = fid == self.canvas_id(workspace);

        let (rects, zoom, pan, (cw, ch)) = (self.native_rects.clone(), self.zoom, self.pan, (shown.width as f32, shown.height as f32));
        let centre = (self.visible_canvases(workspace).len() > 1).then(|| self.stage_centre.clone());
        let mut stage = div()
            .absolute()
            .top(px(16.))
            .left(px(16.))
            .right(px(16.))
            .bottom(px(16.))
            .child(
                canvas(
                    move |b, _, _| {
                        bounds_map.borrow_mut().insert(fid, b);
                        // where the picture is this frame (as `mapping` works it out)
                        let (x, y, s) = place_in(b, (cw, ch), zoom, pan, centre.as_ref().and_then(|c| c.get()));
                        rects.borrow_mut().insert(fid, Bounds::new(point(px(x), px(y)), size(px(cw * s), px(ch * s))));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(match frame {
                // drawn under the UI (native_preview)
                Some(None) => div().into_any_element(),
                Some(Some(f)) => match (self.mapping(workspace, fid), self.stage_bounds.borrow().get(&fid).copied()) {
                    // Placed where the shown is (zoomed and panned).
                    (Some((ox, oy, s)), Some(b)) => crate::frame_view::frame(f)
                        .absolute()
                        .left(px(ox - f32::from(b.origin.x)))
                        .top(px(oy - f32::from(b.origin.y)))
                        .w(px(shown.width as f32 * s))
                        .h(px(shown.height as f32 * s))
                        .object_fit(ObjectFit::Fill)
                        .into_any_element(),
                    _ => crate::frame_view::frame(f).absolute().size_full().object_fit(ObjectFit::Contain).into_any_element(),
                },
                None => div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(tok::text_tertiary())
                    .child("Starting preview…")
                    .into_any_element(),
            });

        let bounds = self.stage_bounds.borrow().get(&fid).copied();
        if let (Some((ox, oy, s)), Some(b)) = (self.mapping(workspace, fid), bounds) {
            let (lx, ly) = (ox - f32::from(b.origin.x), oy - f32::from(b.origin.y));
            let profile = if shown.height > shown.width { self.safe_vertical } else { self.safe_landscape };
            let (cw, ch) = (shown.width as f32 * s, shown.height as f32 * s);
            for z in profile.map_or(&[][..], Profile::zones) {
                let (zx, zy, zw, zh) = z.rect;
                let zone = div()
                    .absolute()
                    .left(px(lx + zx * cw))
                    .top(px(ly + zy * ch))
                    .w(px(zw * cw))
                    .h(px(zh * ch))
                    .border_1()
                    .border_color(tok::canvas_safe_area())
                    .p_1()
                    .text_size(px(10.))
                    .text_color(tok::canvas_safe_area())
                    .child(z.label);
                stage =
                    stage.child(if z.outline { zone.border_dashed() } else { zone.bg(tok::canvas_safe_area_fill()) });
            }
            let selected = studio
                .selected_scene
                .and_then(|id| workspace.scene(id))
                .and_then(|scene| studio.selected_object.and_then(|l| scene.object(l)))
                .and_then(|l| {
                    let scene = studio.selected_scene.and_then(|id| workspace.scene(id))?;
                    self.frame_of(scene, l, fid).map(|lo| (lo, scene.locked(l.id) || l.is_empty(), l.id))
                });
            if let Some((mf, a, b, _)) = self.marquee
                && mf == fid
            {
                let (x0, y0) = (lx + a.0.min(b.0) * s, ly + a.1.min(b.1) * s);
                let (w, h) = ((a.0 - b.0).abs() * s, (a.1 - b.1).abs() * s);
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px(x0))
                        .top(px(y0))
                        .w(px(w))
                        .h(px(h))
                        .border_1()
                        .border_color(tok::canvas_selection())
                        .bg(tok::canvas_safe_area_fill()),
                );
            }
            // Other selected objects: outlines only.
            let extras: Vec<[(f32, f32); 4]> = studio
                .selected_scene
                .and_then(|id| workspace.scene(id))
                .map(|scene| {
                    studio
                        .also_selected
                        .iter()
                        .filter_map(|id| scene.object(*id))
                        .filter_map(|l| self.frame_of(scene, l, fid))
                        .map(|lo| geo::outline(&lo).map(|(px_, py_)| (lx + px_ * s, ly + py_ * s)))
                        .collect()
                })
                .unwrap_or_default();
            if !extras.is_empty() {
                let colour = tok::canvas_selection();
                stage = stage.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let o = bounds.origin;
                            for outline in &extras {
                                let mut path = PathBuilder::stroke(px(1.));
                                path.move_to(point(o.x + px(outline[0].0), o.y + px(outline[0].1)));
                                for p in &outline[1..] {
                                    path.line_to(point(o.x + px(p.0), o.y + px(p.1)));
                                }
                                path.close();
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, colour);
                                }
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                );
            }
            // Sources whose file can't be read: dashed boxes on the editing canvas only.
            if editing && let Some(scene) = studio.selected_scene.and_then(|id| workspace.scene(id)) {
                stage = stage.children(self.cant_read_boxes(scene, workspace, fid, (lx, ly, s)));
            }
            if let Some((l, locked, lid)) = selected {
                let colour = if editing { tok::canvas_selection() } else { tok::text_secondary() };
                let to_stage = move |(px_, py_): (f32, f32)| (lx + px_ * s, ly + py_ * s);
                let outline = geo::outline(&l).map(to_stage);
                let cropping = editing && !locked && self.crop_mode == Some(lid) && !self.crop_leaving;
                // The handle being dragged, or else the one under the pointer: lit up.
                let hot: Option<Handle> = match self.drag.as_ref().filter(|d| d.object == lid) {
                    Some(d) => d.mode.handle(self.rotate_tool),
                    None => self.hover_handle,
                };
                let grabbed = self.drag.as_ref().is_some_and(|d| d.object == lid);
                let grabs = self.grabs;
                // A handle's dot: lit when hot, and a quick pop when grabbed.
                let dot = move |(x, y): (f32, f32), base: f32, round: bool, this: Option<Handle>| -> AnyElement {
                    let is_hot = this.is_some() && this == hot;
                    let size = if is_hot { base * 1.3 } else { base };
                    let el = div()
                        .absolute()
                        .left(px(x - size / 2.))
                        .top(px(y - size / 2.))
                        .size(px(size))
                        .when(round, |d| d.rounded_full())
                        .bg(if is_hot { tok::accent_primary() } else { tok::canvas_selection() })
                        .border_1()
                        .border_color(if is_hot { tok::canvas_selection() } else { tok::canvas_selection_edge() });
                    if is_hot && grabbed {
                        el.with_animation(
                            ElementId::from(("grab", grabs)),
                            Animation::new(std::time::Duration::from_millis(260)),
                            move |el, t| {
                                let sz = size + base * 0.55 * bounce(ease_out_quint())(t);
                                el.left(px(x - sz / 2.)).top(px(y - sz / 2.)).size(px(sz))
                            },
                        )
                        .into_any_element()
                    } else {
                        el.into_any_element()
                    }
                };
                // Crop mode: the whole picture (where it would sit uncropped) with the cut-away
                // part as a ghost (drawn by the engine); the shape's outline; handles on it.
                let crop_view = cropping.then(|| {
                    // The full frame needs the source's size; the shape and handles don't.
                    let source = studio
                        .selected_scene
                        .and_then(|id| workspace.scene(id))
                        .and_then(|sc| sc.object(lid))
                        .and_then(|object| object.source);
                    // (the sizes asked for a few times a second: a redraw when they come)
                    let size = source.and_then(|i| self.sizes.borrow().1.get(&i).copied());
                    let full = size.map(|(w, h)| geo::outline(&geo::uncropped(&l, (w as f32, h as f32))).map(to_stage));
                    let shape: Vec<(f32, f32)> = geo::shape_outline(&l).into_iter().map(to_stage).collect();
                    let (corners, edges) = geo::crop_handles(&l);
                    let handles: Vec<((f32, f32), Handle)> = corners
                        .iter()
                        .map(|(c, p)| (to_stage(*p), Handle::Corner(*c)))
                        .chain(edges.iter().map(|(e, p)| (to_stage(*p), Handle::Edge(*e))))
                        .collect();
                    (full, shape, handles)
                });
                let crop_paths = crop_view.as_ref().map(|(full, shape, _)| (*full, shape.clone()));
                let round_handles =
                    l.shape.is_some_and(|sh| sh.kind != lightair_model::ShapeKind::Rounded || sh.radius > 0.3);
                // The rotate gizmo (rings per axis) replaces the other handles while it's on.
                let gizmo_on = self.rotate_tool && !locked && editing && !cropping;
                // (the rings and crop lines appear at once as their mode starts)
                let (ring_t, crop_t) = (if gizmo_on { 1.0 } else { 0.0 }, if cropping { 1.0 } else { 0.0 });
                let knob = (!locked && editing && !cropping && !gizmo_on).then(|| {
                    (to_stage(geo::rotate_handle(&l, 0.0)), to_stage(geo::rotate_handle(&l, ROTATE_OFFSET / s)))
                });
                // The 3D knob below, mirroring the rotate knob above (a click toggles the gizmo).
                let tilt_knob = (!locked && editing && !cropping)
                    .then(|| (to_stage(geo::tilt_handle(&l, 0.0)), to_stage(geo::tilt_handle(&l, ROTATE_OFFSET / s))));
                let active_axis = self
                    .drag
                    .as_ref()
                    .filter(|d| d.object == lid)
                    .and_then(|d| match d.mode {
                        DragMode::TiltAxis(a) => Some(a),
                        DragMode::Rotate if gizmo_on => Some(geo::Axis::Z),
                        _ => None,
                    })
                    .or(self.gizmo_hover);
                let rings: Vec<Ring> = if gizmo_on {
                    geo::gizmo_rings(&l, gizmo_radius(&l, s))
                        .into_iter()
                        .map(|(axis, pts)| {
                            let hot = active_axis == Some(axis);
                            let colour = if hot {
                                tok::gizmo_active()
                            } else {
                                match axis {
                                    geo::Axis::X => tok::gizmo_x(),
                                    geo::Axis::Y => tok::gizmo_y(),
                                    geo::Axis::Z => tok::gizmo_z(),
                                }
                            };
                            (colour.opacity(ring_t), if hot { 3.5 } else { 2.5 }, pts.into_iter().map(to_stage).collect())
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                // Crop bars at the middle of each side (on the shape), along the side; only once
                // the picture's size is known (a crop counts its pixels), so none that can't crop.
                let croppable = studio
                    .selected_scene
                    .and_then(|id| workspace.scene(id))
                    .and_then(|sc| sc.object(lid)?.source)
                    .is_some_and(|i| self.sizes.borrow().1.contains_key(&i));
                let crop_bars: Vec<CropBar> = if knob.is_some() && croppable {
                    let (_, edges) = geo::crop_handles(&l);
                    let (sin, cos) = l.rotation.to_radians().sin_cos();
                    edges
                        .iter()
                        .map(|(e, p)| {
                            let (cx_, cy_) = to_stage(*p);
                            // Along the side: horizontal for top/bottom, vertical for left/right.
                            let (ux, uy) = match e {
                                geo::Edge::Top | geo::Edge::Bottom => (cos, sin),
                                geo::Edge::Left | geo::Edge::Right => (-sin, cos),
                            };
                            let lit = hot == Some(Handle::Edge(*e));
                            let half = if lit { 12.0 } else { 9.0 };
                            ((cx_ - ux * half, cy_ - uy * half), (cx_ + ux * half, cy_ + uy * half), lit)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                // How the picture looks tilted in 3D, when it is.
                let tilted =
                    (l.tilt_x.abs() > 0.01 || l.tilt_y.abs() > 0.01).then(|| geo::projected_outline(&l).map(to_stage));
                let edge = tok::canvas_selection_edge();
                // The part outside the canvas (not in the picture): shaded and hatched within the
                // outline, around the canvas. Not while cropping, which shows its own.
                let canvas_rect = (lx, ly, lx + cw, ly + ch);
                let beyond = outline.iter().any(|&(x, y)| {
                    x < canvas_rect.0 - 0.5 || y < canvas_rect.1 - 0.5 || x > canvas_rect.2 + 0.5 || y > canvas_rect.3 + 0.5
                });
                let view = (f32::from(b.size.width), f32::from(b.size.height));
                let outside = (beyond && crop_paths.is_none()).then(|| (canvas_rect, geo::hatch(&outline, 7.0, view)));
                // The outline turns with the object, so it's painted as a path.
                stage = stage.child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            let o = bounds.origin;
                            let at = |(x, y): (f32, f32)| point(o.x + px(x), o.y + px(y));
                            if let Some(((x0, y0, x1, y1), lines)) = &outside {
                                // the four bands round the canvas, each clipped to on its own
                                let far = 100_000.0;
                                let bands = [
                                    (-far, -far, far, *y0),
                                    (-far, *y1, far, far),
                                    (-far, *y0, *x0, *y1),
                                    (*x1, *y0, far, *y1),
                                ];
                                for (bx0, by0, bx1, by1) in bands {
                                    let mask = ContentMask { bounds: Bounds::from_corners(at((bx0, by0)), at((bx1, by1))) };
                                    window.with_content_mask(Some(mask), |window| {
                                        let mut fill = PathBuilder::fill();
                                        fill.move_to(at(outline[0]));
                                        for p in &outline[1..] {
                                            fill.line_to(at(*p));
                                        }
                                        fill.close();
                                        if let Ok(path) = fill.build() {
                                            window.paint_path(path, tok::canvas_outside_fill());
                                        }
                                        let mut hatch = PathBuilder::stroke(px(1.));
                                        for (a, b) in lines {
                                            hatch.move_to(at(*a));
                                            hatch.line_to(at(*b));
                                        }
                                        if let Ok(path) = hatch.build() {
                                            window.paint_path(path, tok::canvas_outside_hatch());
                                        }
                                    });
                                }
                            }
                            // While cropping, the shape's outline replaces the box.
                            for (width, c) in [(3.0, edge), (1.0, colour)].into_iter().filter(|_| crop_paths.is_none())
                            {
                                let mut path = PathBuilder::stroke(px(width));
                                path.move_to(at(outline[0]));
                                for p in &outline[1..] {
                                    path.line_to(at(*p));
                                }
                                path.close();
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, c);
                                }
                            }
                            for (colour, width, pts) in &rings {
                                let mut path = PathBuilder::stroke(px(*width));
                                path.move_to(at(pts[0]));
                                for p in &pts[1..] {
                                    path.line_to(at(*p));
                                }
                                path.close();
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, *colour);
                                }
                            }
                            for (from, to) in knob.into_iter().chain(tilt_knob) {
                                let mut path = PathBuilder::stroke(px(1.));
                                path.move_to(at(from));
                                path.line_to(at(to));
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, colour);
                                }
                            }
                            if let Some(t) = &tilted {
                                let mut path = PathBuilder::stroke(px(1.5));
                                path.move_to(at(t[0]));
                                for p in &t[1..] {
                                    path.line_to(at(*p));
                                }
                                path.close();
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, tok::accent_primary());
                                }
                            }
                            for (width, c) in [(6.0, edge), (4.0, colour)] {
                                for (a, b, lit) in &crop_bars {
                                    let (width, c) = match (*lit, width > 5.0) {
                                        (true, true) => (8.0, edge),
                                        (true, false) => (6.0, tok::accent_primary()),
                                        _ => (width, c),
                                    };
                                    let mut path = PathBuilder::stroke(px(width));
                                    path.move_to(at(*a));
                                    path.line_to(at(*b));
                                    if let Ok(path) = path.build() {
                                        window.paint_path(path, c);
                                    }
                                }
                            }
                            if let Some((full, shape)) = &crop_paths {
                                // A hairline round the whole picture (its cut-away part is a ghost).
                                if let Some(full) = full {
                                    let mut line = PathBuilder::stroke(px(1.));
                                    line.move_to(at(full[0]));
                                    for p in &full[1..] {
                                        line.line_to(at(*p));
                                    }
                                    line.close();
                                    if let Ok(path) = line.build() {
                                        window.paint_path(path, tok::canvas_safe_area().opacity(crop_t));
                                    }
                                }
                                for (width, c) in [(3.0, edge.opacity(crop_t)), (1.5, colour.opacity(crop_t))] {
                                    let mut path = PathBuilder::stroke(px(width));
                                    path.move_to(at(shape[0]));
                                    for p in &shape[1..] {
                                        path.line_to(at(*p));
                                    }
                                    path.close();
                                    if let Ok(path) = path.build() {
                                        window.paint_path(path, c);
                                    }
                                }
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                );
                if let Some((_, _, handles)) = &crop_view {
                    stage = stage.child(div().absolute().inset_0().children(handles.iter().map(|(p, h)| dot(*p, 10., round_handles, Some(*h)))));
                }
                if gizmo_on {
                    // The angles under the gizmo, in the rings' colours.
                    // Above the frame, clear of the 3D knob below it.
                    let (gx, _) = to_stage(geo::centre(&l));
                    let top = outline.iter().map(|p| p.1).fold(f32::MAX, f32::min);
                    stage = stage.child(div()
                            .absolute()
                            .left(px(gx - 75.))
                            .top(px(top - 30.))
                            .w(px(150.))
                            .flex()
                            .justify_center()
                            .gap_2()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(tok::scrim())
                            .text_size(px(11.))
                            .font_family(crate::ui::MONO)
                            .child(div().text_color(tok::gizmo_x()).child(format!("X {:.0}°", l.tilt_x)))
                            .child(div().text_color(tok::gizmo_y()).child(format!("Y {:.0}°", l.tilt_y)))
                            .child(div().text_color(tok::gizmo_z()).child(format!("Z {:.0}°", l.rotation))));
                }
                if let Some((_, (tx, ty))) = tilt_knob {
                    // A ring with a dot: "turn in space".
                    let k = if hot == Some(Handle::Tilt) { 18. } else { 14. };
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(tx - k / 2.))
                            .top(px(ty - k / 2.))
                            .size(px(k))
                            .rounded_full()
                            .bg(if gizmo_on { tok::accent_primary() } else { tok::canvas_selection_edge() })
                            .border_2()
                            .border_color(tok::accent_primary())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(4.)).rounded_full().bg(tok::accent_primary())),
                    );
                }
                if let Some((_, k)) = knob {
                    stage = stage.child(dot(k, 10., true, Some(Handle::Rotate)));
                    // geo::outline goes round: top left, top right, bottom right, bottom left.
                    let corners = [Corner::TopLeft, Corner::TopRight, Corner::BottomRight, Corner::BottomLeft];
                    for (p, c) in outline.into_iter().zip(corners) {
                        stage = stage.child(dot(p, 8., false, Some(Handle::Corner(c))));
                    }
                }
                // What the drag is doing, by the pointer.
                if let (Some(d), Some((pf, p))) =
                    (self.drag.as_ref().filter(|d| d.object == lid && d.moved), self.pointer)
                    && pf == fid
                {
                    let text = match d.mode {
                        DragMode::Move => format!("{:.0}, {:.0}", l.x, l.y),
                        DragMode::Resize(_) => format!("{:.0} × {:.0}", l.width, l.height),
                        DragMode::Rotate => format!("{:.0}°", l.rotation),
                        DragMode::Crop(_, (w, h)) | DragMode::CropEdge(_, (w, h)) | DragMode::CropPan((w, h)) => {
                            let c = l.crop;
                            format!(
                                "{:.0} × {:.0} px",
                                (w - (c.left + c.right) as f32).max(0.0),
                                (h - (c.top + c.bottom) as f32).max(0.0)
                            )
                        }
                        DragMode::Tilt => format!("X {:.0}°  Y {:.0}°", l.tilt_x, l.tilt_y),
                        DragMode::TiltAxis(geo::Axis::X) => format!("X {:.0}°", l.tilt_x),
                        DragMode::TiltAxis(_) => format!("Y {:.0}°", l.tilt_y),
                    };
                    let (px_, py_) = to_stage(p);
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(px_ + 14.))
                            .top(px(py_ + 18.))
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(tok::accent_primary())
                            .text_color(tok::canvas_selection())
                            .text_size(px(11.))
                            .font_family(crate::ui::MONO)
                            .whitespace_nowrap()
                            .child(text),
                    );
                }
            }
            // A selected empty: its pivot, as a small crosshair.
            if let Some(pivot) = studio.selected_scene.and_then(|id| workspace.scene(id)).and_then(|scene| {
                let l = studio.selected_object.and_then(|id| scene.object(id)).filter(|l| l.is_empty())?;
                scene.world(l.id, fid)
            }) {
                let (px_, py_) = (lx + pivot.x * s, ly + pivot.y * s);
                for (w, h) in [(18.0, 2.0), (2.0, 18.0)] {
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(px_ - w / 2.))
                            .top(px(py_ - h / 2.))
                            .w(px(w))
                            .h(px(h))
                            .bg(tok::accent_primary()),
                    );
                }
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px(px_ - 5.))
                        .top(px(py_ - 5.))
                        .size(px(10.))
                        .rounded_full()
                        .border_2()
                        .border_color(tok::accent_primary()),
                );
            }
            if editing {
                for (vertical, at) in &self.guides {
                    let g = div().absolute().bg(tok::canvas_guide());
                    stage = stage.child(if *vertical {
                        g.left(px(lx + at * s)).top(px(ly)).w(px(1.)).h(px(shown.height as f32 * s))
                    } else {
                        g.top(px(ly + at * s)).left(px(lx)).h(px(1.)).w(px(shown.width as f32 * s))
                    });
                }
            }
        }
        div().relative().flex_1().h_full().min_w_0().child(stage)
    }

    fn canvas_panel(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let live = runtime().any_stream_running();
        // the layer under the window it's in: the main window's, or its own window's
        let layer = if self.canvas_out { self.canvas_native.clone() } else { self.native.clone() };
        let native = layer.borrow().is_some();
        let stages: Vec<AnyElement> =
            self.visible_canvases(workspace).iter().map(|f| self.stage(workspace, f, cx).into_any_element()).collect();
        let well =
            div().flex().flex_1().min_h_0().child(
                div()
                    .id("canvas")
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!native, |d| d.bg(tok::bg_canvas_well()))
                    .when(live, |d| d.border_2().border_color(tok::live()))
                    .cursor(self.canvas_cursor(workspace, cx))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::canvas_right_down))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|this, ev: &MouseDownEvent, _, _| this.panning = Some((ev.position, this.pan))),
                    )
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::canvas_up))
                    .on_scroll(cx.listener(Self::canvas_scroll))
                    .on_pinch(cx.listener(Self::canvas_pinch))
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::canvas_down))
                    .on_mouse_move(cx.listener(Self::canvas_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::canvas_up))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::canvas_up))
                    // first: the area's middle, which the stages zoom about side by side
                    .child({
                        let centre = self.stage_centre.clone();
                        canvas(
                            move |b, _, _| {
                                let c = b.center();
                                centre.set(Some((f32::from(c.x), f32::from(c.y))));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    })
                    .children(stages)
                    .children(self.canvas_text_overlay(cx))
                    .children(self.privacy_overlay(cx))
                    .children(self.preview_chip())
                    // last: the stages have said where their pictures are this frame
                    .when(native, |d| {
                        let (n, rects) = (layer.clone(), self.native_rects.clone());
                        let shown: Vec<Id> = self.visible_canvases(workspace).iter().map(|c| c.id).collect();
                        d.child(
                            canvas(
                                move |b, _, _| {
                                    let rects = rects.borrow();
                                    let pictures: Vec<(Id, Bounds<Pixels>)> =
                                        shown.iter().filter_map(|id| rects.get(id).map(|r| (*id, *r))).collect();
                                    if let Some(n) = n.borrow_mut().as_mut() {
                                        n.place(Some(b), &pictures);
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                    })
                    .child(self.canvas_controls(workspace, cx))
                    .drag_over::<assets::DraggedAsset>(|s, _, _, _| s.border_2().border_color(tok::accent_primary()))
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.border_2().border_color(tok::accent_primary()))
                    .on_drop(cx.listener(|this, a: &assets::DraggedAsset, window, cx| {
                        this.drop_asset_on_canvas(&a.0, window, cx)
                    }))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        this.drop_files_on_canvas(paths.paths(), window, cx)
                    }))
                    .context_menu({
                        let shell = cx.entity().downgrade();
                        move |m, window, cx| menus::object_menu(m, &shell, window, cx)
                    }),
            );
        // (the panel's own background where the preview doesn't show through)
        // (the column widens in beside the stage and narrows away)
        let seen = self.cue_scenes || self.widths.borrow().contains_key("program-col");
        let column = seen.then(|| self.program_column(workspace, cx));
        let well = match column.and_then(|c| self.revealed("program-col", self.cue_scenes, 0.0, true, true, div().flex().h_full().bg(tok::bg_panel()).child(c))) {
            Some(column) => well.child(column),
            None => well,
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().bg(tok::bg_panel()).child(self.canvas_tabs(workspace, cx)))
            .child(well)
    }

    /// Per-canvas visibility, and copying this object's layout from another canvas.
    fn canvases_section(&self, workspace: &Workspace, object: &Object, scene: Id, cx: &mut Context<Self>) -> AnyElement {
        let active = self.canvas_id(workspace);
        let mut col = div().flex().flex_col().gap_1p5().pt_3().mt_1().border_t_1().border_color(tok::border()).child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text_secondary())
                .child("CANVASES"),
        );
        let Some(here) = workspace.canvas(active).cloned() else { return col.into_any_element() };
        for (i, f) in workspace.canvases.iter().enumerate() {
            let (fid, lid) = (f.id, object.id);
            let visible = object.layouts.get(&fid).is_some_and(|l| l.visible);
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    ui::icon_button(
                        ("canvas-eye", i),
                        if visible { "eye" } else { "eye-off" },
                        if visible { tok::text_secondary() } else { tok::text_tertiary() },
                    )
                    .flex_none()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.exec(Command::SetObjectVisible { scene, object: lid, canvas: fid, visible: !visible }, cx)
                    })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if visible { tok::text() } else { tok::text_tertiary() })
                        .child(format!("{} {}×{}", f.name, f.width, f.height)),
                );
            // Copy this canvas's layout into the canvas being edited (reframed to its shape).
            if fid != active
                && let (Some(from), Some(current)) = (object.layouts.get(&fid), object.layouts.get(&active))
            {
                let layout = Layout { visible: current.visible, ..crate::reframe::reframe(from, f, &here) };
                let cmd = Command::SetLayout { scene, object: lid, canvas: active, layout };
                row = row.child(
                    Button::new(("copy-layout", i))
                        .flex_none()
                        .label("Use this layout")
                        .xsmall()
                        .ghost()
                        .tooltip(format!("Copy the {} layout into {}", f.name, here.name))
                        .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                );
            }
            col = col.child(row);
        }
        col.into_any_element()
    }

    /// Several objects selected: align them, or delete them.
    fn multi_inspector(
        &self,
        scene: &Scene,
        canvas: &Canvas,
        selection: &[Id],
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (sid, fid) = (scene.id, canvas.id);
        let objects: Vec<(Id, Layout)> = selection
            .iter()
            .filter_map(|id| scene.object(*id).filter(|l| !scene.locked(l.id)))
            .filter_map(|l| self.frame_of(scene, l, fid).map(|lo| (l.id, lo)))
            .collect();
        let align_button = |i: usize, icon: &'static str, tip: &'static str, how: geo::Align| {
            let objects = objects.clone();
            ui::icon_button(("align", i), icon, tok::text_secondary())
                .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let layouts: Vec<Layout> = objects.iter().map(|(_, l)| *l).collect();
                    let aligned = geo::align(&layouts, how);
                    let moved = objects.iter().map(|(id, _)| *id).zip(aligned).collect();
                    this.set_layouts(sid, fid, moved, "Align objects", cx);
                }))
        };
        let row = div()
            .flex()
            .gap_1()
            .child(align_button(0, "align-start-vertical", "Align left edges", geo::Align::Left))
            .child(align_button(1, "align-center-vertical", "Align centres", geo::Align::Centre))
            .child(align_button(2, "align-end-vertical", "Align right edges", geo::Align::Right))
            .child(div().w(px(8.)))
            .child(align_button(3, "align-start-horizontal", "Align top edges", geo::Align::Top))
            .child(align_button(4, "align-center-horizontal", "Align middles", geo::Align::Middle))
            .child(align_button(5, "align-end-horizontal", "Align bottom edges", geo::Align::Bottom));
        let distribute_button = |i: usize, icon: &'static str, tip: &'static str, horizontal: bool| {
            let objects = objects.clone();
            ui::icon_button(("distribute", i), icon, tok::text_secondary())
                .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let layouts: Vec<Layout> = objects.iter().map(|(_, l)| *l).collect();
                    let spaced = geo::distribute(&layouts, horizontal);
                    let moved = objects.iter().map(|(id, _)| *id).zip(spaced).collect();
                    this.set_layouts(sid, fid, moved, "Distribute objects", cx);
                }))
        };
        let row = row.child(div().w(px(8.))).when(objects.len() >= 3, |r| {
            r.child(distribute_button(0, "align-horizontal-distribute-center", "Space evenly across", true))
                .child(distribute_button(1, "align-vertical-distribute-center", "Space evenly down", false))
        });
        body.child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{} objects selected", selection.len())))
            .child(div().text_color(tok::text_tertiary()).child("Drag any of them to move them together."))
            .child(row)
            .child(
                Button::new("delete-objects")
                    .label("Delete")
                    .small()
                    .danger()
                    .on_click(cx.listener(|this, _, _, cx| this.delete_selection(cx))),
            )
            .into_any_element()
    }

    fn inspector(&self, workspace: &Workspace, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let canvas = self.current_canvas(workspace).clone();
        let scene = studio.selected_scene.and_then(|id| workspace.scene(id)).cloned();
        let object = scene.as_ref().and_then(|s| studio.selected_object.and_then(|l| s.object(l))).cloned();
        let selection = studio.selection();
        let track = studio.selected_track.and_then(|t| workspace.track(t)).cloned();
        let strip = studio.selected_track.and_then(|t| lightair_model::MixerStrip::find(workspace, t));
        let (subject_scene, subject_track) = (studio.selected_scene, studio.selected_track);
        let mut body = div().flex().flex_col().gap_3().px_3();
        if let (Some(sc), Some(l)) = (&scene, &object)
            && selection.len() == 1
            && let Some(bar) = self.prefab_bar(sc.id, l, cx)
        {
            body = body.child(div().pt_2().child(bar));
        }
        let content = match (scene, object) {
            (_, None) if track.is_some() => self.track_inspector(workspace, track.as_deref().unwrap(), body, cx),
            (_, None) if strip.is_some() => self.strip_inspector(workspace, strip.unwrap(), body, cx),
            (Some(scene), Some(_)) if selection.len() > 1 => {
                self.multi_inspector(&scene, &canvas, &selection, body, cx)
            }
            (Some(scene), Some(object)) if object.is_empty() => self.empty_inspector(&scene, &object, &canvas, body, cx),
            (Some(scene), Some(object)) => self.object_inspector(workspace, &scene, &object, &canvas, body, cx),
            (Some(scene), None) => {
                let (sid, on_air) = (scene.id, workspace.program == Some(scene.id));
                let header = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .child(ui::icon("layout-dashboard").size(px(16.)).text_color(tok::text_secondary()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(scene.name.clone()),
                    )
                    .when(on_air, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::live())
                                .child("ON AIR"),
                        )
                    })
                    .child(
                        ui::icon_button("delete-scene", "trash", tok::text_secondary())
                            .tooltip(|w, cx| Tooltip::new("Delete scene").build(w, cx))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.exec(Command::RemoveScene { scene: sid }, cx)),
                            ),
                    );
                let info = div().text_size(px(12.)).text_color(tok::text_secondary()).child(format!(
                    "{} object{} · {}×{} @ {} fps",
                    scene.objects.len(),
                    if scene.objects.len() == 1 { "" } else { "s" },
                    canvas.width,
                    canvas.height,
                    settings::canvas_fps_label(canvas.fps_num, canvas.fps_den)
                ));
                // How switching to this scene looks on air: the show's default, or its own.
                let transition = self
                    .section(
                        "Transition",
                        Some(
                            ui::info(
                                "transition-info",
                                "How switching to this scene looks on air. All scenes: the default every switch uses. This scene: its own, used whenever you switch to it.",
                            )
                            .into_any_element(),
                        ),
                        cx,
                    )
                    .child(self.transition_picker(workspace, &scene, cx));
                body.child(header).child(info).child(transition).into_any_element()
            }
            _ => body.child(div().text_color(tok::text_tertiary()).child("Nothing selected")).into_any_element(),
        };
        // a new subject: its sections start at rest
        {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (subject_scene, &selection, subject_track).hash(&mut h);
            let key = h.finish();
            let mut subject = self.inspector_subject.borrow_mut();
            if *subject != key {
                *subject = key;
                self.section_folds.borrow_mut().clear();
            }
        }
        div().flex().flex_col().size_full().pt_2().child(self.lobby_group(cx)).child(
            div()
                .id("inspector-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .pb_3()
                .scroll_y_with("inspector-scroll", &self.inspector_scroll)
                .child(div().w_full().child(content)),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let issue = studio.issue.clone();
        let notice = studio.notice_shown().cloned();
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_3()
            .border_t_1()
            .border_color(tok::border())
            .text_size(px(11.))
            .text_color(tok::text_secondary())
            .children(self.console_chip(cx))
            .children(self.plugin_activity_chip(cx))
            // one line: what doesn't fit is on hover
            .children(issue.map(|i| {
                // a warning or an error: a glyph so colour isn't the only signal, and for a
                // recording stopped on a full disk, a link to its file
                let colour = match &notice {
                    Some(n) if n.error => tok::error(),
                    Some(_) => tok::warn(),
                    None => tok::text_secondary(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .min_w_0()
                    .text_color(colour)
                    .children(notice.as_ref().map(|n| {
                        ui::icon(if n.error { "circle-x" } else { "triangle-alert" }).flex_none().size(px(12.))
                    }))
                    .child(div().id("status-issue").min_w_0().truncate().tooltip(ui::tip(i.clone())).child(i))
                    .children(notice.and_then(|n| n.file).map(|file| {
                        div()
                            .id("status-show-file")
                            .flex_none()
                            .cursor_pointer()
                            .underline()
                            .child("Show file")
                            .on_click(move |_, _, _| {
                                let _ = lightair_platform::files::reveal(&file);
                            })
                    }))
            }))
            .child(div().flex_1())
            // free space for recordings, then the frame rate and frame time (their details open upward)
            // guests' own recordings coming in (their overview opens from it)
            .children(self.guests_footer(cx))
            .child(div().flex_none().child(self.storage.clone()))
            .child(div().flex_none().child(self.perf.clone()))
            .child(div().flex_none().text_color(tok::text_tertiary()).child(concat!("Lightair ", env!("CARGO_PKG_VERSION"))))
    }
}

/// The FPS · ms readout at the right of the status bar, and the details it opens. A view of its
/// own so the studio's 1 Hz reading redraws only this, not the whole window.
struct PerformanceView {
    studio: Entity<Studio>,
    window: WeakEntity<StudioWindow>,
}

impl PerformanceView {
    fn new(studio: Entity<Studio>, window: WeakEntity<StudioWindow>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&studio, |_, _, _: &crate::studio::StatsRead, cx| cx.notify()).detach();
        Self { studio, window }
    }
}

impl Render for PerformanceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let studio = self.studio.read(cx);
        let stats = studio.stats;
        let recent = studio.recent_lagged;
        let dot = if stats.active_fps > 0.0 && recent == 0 { tok::ok() } else { tok::warn() };
        let compact = false;
        let window = self.window.upgrade();
        let preview =
            window.as_ref().map_or(0, |w| w.read(cx).previews.values().map(|p| p.frames()).max().unwrap_or(0));
        let open = window.as_ref().is_some_and(|w| w.read(cx).perf_open);
        // Fixed-width digits so the numbers don't jiggle as they change.
        let readout = div()
            .id("performance")
            .flex()
            .items_center()
            .gap_2()
            .h(px(24.))
            .px_2()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(11.))
            .font_family(crate::ui::MONO)
            .text_color(tok::text_secondary())
            .when(open, |d| d.bg(tok::bg_raised()))
            .hover(|d| d.bg(tok::bg_raised()))
            .child(div().size(px(8.)).rounded_full().bg(dot))
            .when(!compact, |d| d.child(format!("{:>4.1} FPS", stats.active_fps)).child(format!("{:>4.1} ms", stats.average_frame_time_ms)))
            .when(compact, |d| d.tooltip(ui::tip(format!("{:.1} FPS · {:.1} ms a frame", stats.active_fps, stats.average_frame_time_ms))))
            .on_click(cx.listener(|this, _, _, cx| {
                this.window
                    .update(cx, |w, cx| {
                        w.perf_open = !w.perf_open;
                        cx.notify();
                    })
                    .ok();
            }));
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .justify_between()
                .gap_6()
                .child(div().text_color(tok::text_secondary()).child(label))
                .child(div().font_family(crate::ui::MONO).text_color(tok::text()).child(value))
        };
        let share = if stats.total_frames > 0 {
            format!(" ({:.2}%)", stats.lagged_frames as f64 * 100.0 / stats.total_frames as f64)
        } else {
            String::new()
        };
        let encoder_skipped = lightair_host::outputs::primary_skipped_frames();
        let network_dropped: i64 =
            lightair_host::outputs::runtime().streams().iter().map(|(_, st)| st.dropped_frames.max(0) as i64).sum();
        let panel = open.then(|| {
            deferred(div()
                    .id("performance-panel")
                    .absolute()
                    .bottom(px(30.))
                    .right_0()
                    .w(px(260.))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .rounded(px(8.))
                    .bg(tok::bg_header())
                    .border_1()
                    .border_color(tok::border_header())
                    .shadow_lg()
                    .text_size(px(12.))
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.window
                            .update(cx, |w, cx| {
                                w.perf_open = false;
                                cx.notify();
                            })
                            .ok();
                    }))
                    .child(div().font_weight(FontWeight::SEMIBOLD).pb_1().child("Performance"))
                    .child(row("Frame rate", format!("{:.1} fps", stats.active_fps)))
                    .child(row("Render time", format!("{:.1} ms", stats.average_frame_time_ms)))
                    .child(row("Frames rendered", stats.total_frames.to_string()))
                    .child(row("Frames late", format!("{}{share}", stats.lagged_frames)))
                    .child(row("Late in the last second", recent.to_string()))
                    .child(row("Skipped (encoder too slow)", encoder_skipped.to_string()))
                    .child(row("Dropped (network)", network_dropped.to_string()))
                    .child(row("Preview frames", preview.to_string()))
                    .child(div().pt_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(
                        "Three causes, kept apart: late (the renderer couldn't finish a frame in time), skipped (an encoder couldn't keep up) and dropped (the connection couldn't take them). A few late frames at start-up are normal.",
                    )))
            .with_priority(1)
        });
        div().relative().child(readout).children(panel)
    }
}

/// How long a hovered transition tile plays its preview (A, the switch, B), seconds.
const TRANSITION_PLAY: f32 = 1.8;

/// A transition, drawn small: scene A (slate, a light card on the left) becoming scene B
/// (warm, a dark card on the right). `t`: how far through (0 A .. 1 B) while it plays;
/// `None`: a still that shows what the transition does.
fn transition_preview(kind: TransitionKind, direction: Direction, t: Option<f32>) -> Div {
    let still = t.is_none();
    let t = t.unwrap_or(match kind {
        TransitionKind::Slide | TransitionKind::Dip => 0.38,
        TransitionKind::Stinger => 0.45,
        _ => 0.5,
    });
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    let e = ease(t);
    let a_bg: Hsla = rgb(0x3A4150).into();
    let b_bg: Hsla = rgb(0xE07B39).into();
    let card = |x: f32, y: f32, w: f32, h: f32, colour: Hsla| {
        div().absolute().left(relative(x)).top(relative(y)).w(relative(w)).h(relative(h)).rounded(px(2.)).bg(colour)
    };
    let a_card: Hsla = rgb(0xE9EAEE).into();
    let b_card: Hsla = rgb(0x24201E).into();
    // a whole scene, placed at (x, y) of the frame
    let scene = |b: bool, x: f32, y: f32| {
        div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .size_full()
            .bg(if b { b_bg } else { a_bg })
            .child(if b { card(0.52, 0.24, 0.32, 0.52, b_card) } else { card(0.14, 0.3, 0.36, 0.4, a_card) })
    };
    let frame = div().relative().w_full().h(px(34.)).rounded(px(4.)).overflow_hidden();
    match kind {
        // a still cut: the two scenes as two frames, a gap between (no blend, a jump)
        TransitionKind::Cut if still => frame
            .child(scene(false, 0.0, 0.0))
            .child(scene(true, 0.54, 0.0))
            .child(div().absolute().left(relative(0.46)).top_0().w(relative(0.08)).h_full().bg(tok::bg_app())),
        TransitionKind::Cut => frame.child(scene(t >= 0.5, 0.0, 0.0)),
        TransitionKind::Fade => frame.child(scene(false, 0.0, 0.0)).child(scene(true, 0.0, 0.0).opacity(e)),
        // the backgrounds crossfade while one card glides to where it is in B
        TransitionKind::Move => {
            let lerp = |a: f32, b: f32| a + (b - a) * e;
            frame
                .child(div().absolute().size_full().bg(a_bg))
                .child(div().absolute().size_full().bg(b_bg).opacity(e))
                .child(card(lerp(0.14, 0.52), lerp(0.3, 0.24), lerp(0.36, 0.32), lerp(0.4, 0.52), a_card))
        }
        TransitionKind::Slide => {
            let (dx, dy) = match direction {
                Direction::Left => (-1.0, 0.0),
                Direction::Right => (1.0, 0.0),
                Direction::Up => (0.0, -1.0),
                Direction::Down => (0.0, 1.0),
            };
            frame.child(scene(false, dx * e, dy * e)).child(scene(true, -dx * (1.0 - e), -dy * (1.0 - e)))
        }
        // B revealed from the right edge, with a bright edge line
        TransitionKind::Wipe => {
            let w = e.max(0.001);
            frame
                .child(scene(false, 0.0, 0.0))
                .child(
                    div()
                        .absolute()
                        .left(relative(1.0 - w))
                        .top_0()
                        .w(relative(w))
                        .h_full()
                        .overflow_hidden()
                        .child(div().absolute().left(relative(-(1.0 - w) / w)).top_0().w(relative(1.0 / w)).h_full().child(scene(true, 0.0, 0.0))),
                )
                .child(div().absolute().left(relative(1.0 - w)).top_0().w(px(1.5)).h_full().bg(rgb(0xFFFFFF)))
        }
        // through black: A darkens, then B comes up
        TransitionKind::Dip => frame
            .child(scene(t >= 0.5, 0.0, 0.0))
            .child(div().absolute().size_full().bg(rgb(0x000000)).opacity(1.0 - (2.0 * t - 1.0).abs())),
        // a band sweeps across, the scenes swapping behind it
        TransitionKind::Stinger => frame
            .child(scene(t >= 0.5, 0.0, 0.0))
            .child(div().absolute().left(relative(-0.55 + 1.6 * t)).top_0().w(relative(0.5)).h_full().bg(rgb(0x7C5CFF))),
        // a graphic grows over the middle, the scenes swapping behind it
        TransitionKind::Scene => {
            let g = 1.0 - (2.0 * t - 1.0).abs();
            frame.child(scene(t >= 0.5, 0.0, 0.0)).child(
                div()
                    .absolute()
                    .left(relative(0.5 - 0.3 * g))
                    .top(relative(0.5 - 0.45 * g))
                    .w(relative(0.6 * g))
                    .h(relative(0.9 * g))
                    .rounded(px(4.))
                    .bg(rgb(0xF5A524)),
            )
        }
        // one of the catalogue's (picked from its menu, not a tile): shown as a crossfade
        TransitionKind::Look(_) => frame.child(scene(false, 0.0, 0.0)).child(scene(true, 0.0, 0.0).opacity(e)),
    }
}

/// Room on the title bar's left: macOS's window buttons sit there (the window's title bar is
/// see-through); elsewhere just a margin.
const TITLE_BAR_LEFT: f32 = if cfg!(target_os = "macos") { 84.0 } else { 12.0 };

/// Windows: the width of the window's buttons (three, 46 px each, as Windows draws them).
/// "Go live" in semibold, its i's dot in the live red: the word set whole with a dotless ı (so
/// it keeps its spacing), and the dot painted where the i's dot goes, measured from the word.
fn go_live_label() -> Div {
    const WORD: &str = "Go l\u{131}ve";
    const SIZE: f32 = 14.0;
    const LINE: f32 = 18.0;
    const DOT: f32 = 3.0;
    // the dot's top, from the top of the line (14 pt semibold, 18 pt line)
    const DOT_TOP: f32 = 3.3;
    div()
        .relative()
        .text_size(px(SIZE))
        .line_height(px(LINE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(WORD)
        .child(
            canvas(
                |_, _, _| {},
                |b, _, window, _| {
                    let style = window.text_style();
                    let font_size = style.font_size.to_pixels(window.rem_size());
                    let width = |text: &'static str| {
                        window.text_system().shape_line(text.into(), font_size, &[style.to_run(text.len())], None).width
                    };
                    // the ı: after "Go l", as wide as itself
                    let (from, to) = (width("Go l"), width("Go l\u{131}"));
                    let x = b.origin.x + (from + to) / 2.0 - px(DOT / 2.0);
                    let dot = Bounds::new(point(x, b.origin.y + px(DOT_TOP)), size(px(DOT), px(DOT)));
                    window.paint_quad(fill(dot, tok::live()).corner_radii(px(DOT / 2.0)));
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

impl StudioWindow {
    /// Windows: the menu bar, a row of its own under the title bar.
    #[cfg(windows)]
    fn windows_menu_bar(&self) -> impl IntoElement {
        div()
            .flex_none()
            .h(px(30.))
            .px_1()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(tok::border())
            .bg(tok::bg_app())
            .child(self.menu_bar.clone())
    }

    #[cfg(not(windows))]
    fn windows_menu_bar(&self) -> impl IntoElement {
        div()
    }
}

fn window_controls_width() -> f32 {
    if cfg!(windows) { 3.0 * 46.0 } else { 0.0 }
}

/// Windows' icon font for its window buttons: Segoe Fluent Icons (Windows 11), else Segoe MDL2
/// Assets (Windows 10), which has the same glyphs.
fn caption_font() -> &'static str {
    static FONT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        let fonts = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\Windows".into()).join("Fonts");
        if fonts.join("SegoeIcons.ttf").exists() { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" }
    })
}

/// Windows: minimise, maximise (restore) and close, at the title bar's right, drawn as Windows
/// draws them. Windows itself handles them (their areas answer its hit-tests), so they behave
/// as a native window's: Snap Layouts on maximise, and so on.
fn window_controls(maximized: bool) -> impl IntoElement {
    let button = |id: &'static str, glyph: char, area: WindowControlArea, close: bool| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(46.))
            .h_full()
            .flex_none()
            .font_family(caption_font())
            .text_size(px(10.))
            .text_color(tok::text_secondary())
            .when(close, |d| {
                d.hover(|s| s.bg(rgb(0xC42B1C)).text_color(rgb(0xFFFFFF))).active(|s| s.bg(rgb(0xB22A1C)).text_color(rgb(0xFFFFFF)))
            })
            .when(!close, |d| d.hover(|s| s.bg(tok::bg_selected()).text_color(tok::text())).active(|s| s.bg(tok::bg_selected())))
            .window_control_area(area)
            .child(glyph.to_string())
    };
    div()
        .flex()
        .h_full()
        .flex_none()
        .child(button("window-minimize", '\u{E921}', WindowControlArea::Min, false))
        .child(button("window-maximize", if maximized { '\u{E923}' } else { '\u{E922}' }, WindowControlArea::Max, false))
        .child(button("window-close", '\u{E8BB}', WindowControlArea::Close, true))
}

/// Where the place tabs' pill is on its way: its left edge and its width.
type PillEase = (ui::motion::Eased, ui::motion::Eased);

/// The Library, Live and Editor tabs' left edge and width, as last drawn.
type PlaceTabs = [Option<(f32, f32)>; 3];

/// geometry::place for a stage's bounds: zoomed about `centre`, or about the stage's own middle.
fn place_in(cell: Bounds<Pixels>, canvas: (f32, f32), zoom: f32, pan: (f32, f32), centre: Option<(f32, f32)>) -> (f32, f32, f32) {
    let (x, y) = (f32::from(cell.origin.x), f32::from(cell.origin.y));
    let (w, h) = (f32::from(cell.size.width), f32::from(cell.size.height));
    geo::place((x, y, w, h), canvas, zoom, pan, centre.unwrap_or((x + w / 2.0, y + h / 2.0)))
}

#[cfg(test)]
mod keys {
    /// Every shortcut needs a modifier or a key that types nothing: a plain letter, digit or
    /// sign would be taken from text fields.
    #[test]
    fn no_shortcut_is_a_plain_typing_key() {
        for file in [include_str!("shell.rs"), include_str!("editor.rs")] {
            for (i, _) in file.match_indices("KeyBinding::new(\"") {
                let rest = &file[i + 17..];
                let key = &rest[..rest.find('"').unwrap()];
                let plain = key.chars().count() == 1 || (key.starts_with("shift-") && key.chars().count() == 7);
                assert!(!plain, "a shortcut on a typing key: {key:?}");
            }
        }
    }
}
