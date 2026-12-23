//! The Editor (docs/plans/video-editor.md): a multi-track video editor on the workspace's
//! projects. Media on the left (the workspace's Library items and files imported into the
//! project), the player in the middle, the inspector on the right, the timeline below.
//!
//! The work is `lightair_render`'s: frames for the player and playback, and the export, on threads
//! of their own. The project is saved as it changes; undo and redo step through its versions.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::edit::Edit;
use lightair_render::seqrender::SequenceRenderer;
use lightair_render::sequence::{Canvas, Project, Media, MediaKind, SeqMut, SeqRef, Sequence, Part, TrackKind, Transform, TransitionKind};
use lightair_render::zoom;
use lightair_render::multicam::Multicam;
use multicam::multicam_name;
use lightair_store::recordings::{File as ItemFile, Index, Item, Kind};

use crate::studio::Studio;
use crate::ui::{self, tok};

pub mod api;
mod take_look;
mod markers;
mod scenes;
mod multicam_sheet;
mod transcript_panel;
mod keys_ui;
mod keys_lane;
mod speedup;
mod highlights;
mod audio;
pub(crate) mod compositions;
mod templates;
mod bake;
mod render_process;
// the compositions' screens (docs/plans/editor-compositions-design.md)
mod batch;
mod blocks_panel;
pub(crate) mod scopes;
mod comp_ui;
mod lanes;
mod lanes_tray;
mod face_study;
mod fx_inspector;
mod track_ui;
mod new_sheet;
mod variables_panel;
mod backgrounds;
mod frames;
mod canvases;
mod cant_read;
mod guest_files;
mod relink;
mod compose;
pub mod commands;
mod effects;
mod export;
mod frame_time;
pub(crate) mod kit;
mod ghost;
mod grade;
mod luts;
mod model;
mod multicam;
mod newer;
mod track_fx;
mod tracking;
mod grids;
mod looks;
mod text_styles;
mod fonts;
mod docked;
mod ducking;
mod menus;
mod mixer;
mod mix_doc;
mod clip_keys;
mod trans_ui;
mod publish;
mod connections;
mod voice_text;
mod dubbing;
mod fix_word;
mod panels;
mod speaker;
mod speed;
mod playback;
mod pointer_lane;
mod media_list;
mod sheets;
mod proxies;
mod collect;
mod versions;
mod api_media;
mod reframe;
mod recorded_rate;
mod stabilise;
mod steps;
mod camera_bg;
mod select;
mod source;
mod stage;
pub(crate) mod take_player;
mod tools;
mod transport;
mod trim;
mod voiceover;
mod words;
mod scene_view;
mod screen_zooms;
mod zooms;
mod layouts;
mod layout_maker;
use lightair_render::sequence::Content;
use looks::{heading, label, label_hint, line};
use crate::ui::ScrollY;
pub use panels::{EditorPane, EditorView, Pane, Tick};

/// A caption line: start and end (ms), its words, and each word's timing (may be empty).
pub(crate) type CaptionLine = (u64, u64, String, Vec<(u64, u64)>);

/// What the background work sends back.
enum Done {
    /// A frame for the player (made into an image off the window's thread).
    Frame(u64, Option<Picture>, Vec<lightair_render::seqrender::Placed>),
    /// A frame for the source viewer.
    SourceFrame(Option<Picture>),
    /// A frame the player skipped to keep up while playing (the dropped-frame readout).
    Dropped,
    /// A file's frame rate, codec, timecode and reel, read.
    Facts(Id, Option<lightair_render::media_facts::Facts>),
    /// Collect files: how far the copy is, and its end.
    CollectProgress(collect::Progress),
    Collected(Box<collect::Collected>),
    Progress(f32),
    Exported(Result<PathBuf, String>),
    /// One of several canvases exported (the export goes on).
    ExportedOne(Result<PathBuf, String>),
    /// The YouTube upload's news (editor/publish).
    YouTube(publish::Event),
    /// A service's news (editor/connections).
    Connect(connections::Event),
    /// A voice-over made from text (editor/voice_text).
    Voice(voice_text::Event),
    /// While playing: each track's level and the master's (peaks, left and right).
    Levels(mixer::Levels, (f32, f32)),
    /// The canvas's loudness, measured at a change (`revision`).
    Measured(u64, Option<lightair_render::loudness::Loudness>),
    /// Media made from Library items or files (probing takes a moment), and where they go (on
    /// a track, if given).
    Media(Vec<Part>, Put, Option<usize>),
    /// Caption lines heard in the project's sound.
    Captions(Result<Vec<CaptionLine>, String>),
    Downloaded(Result<(), String>),
    /// Files an import couldn't read, and why (cant_read.rs).
    Rejected(Vec<(String, lightair_render::unreadable::Cause)>),
    /// A project file checked for whether it opens, and a file put in a medium's place.
    Checked(PathBuf, Result<(), lightair_render::unreadable::Cause>),
    /// Guests' files that have come (a raw recording's, editor/guest_files): each medium's
    /// facts read from its file.
    GuestsArrived(Vec<(Id, Media)>, Vec<(Id, PathBuf, u64)>),
    Relinked(Id, Result<Media, lightair_render::unreadable::Cause>),
    /// Relink media (relink.rs): what a folder held for each offline file (the scan's number),
    /// and the chosen files read (by the old path).
    RelinkScan(u64, Vec<relink::Found>),
    RelinkedAll(Vec<(PathBuf, Result<Media, lightair_render::unreadable::Cause>)>),
    /// Playback reached the end.
    Ended,
    /// A file's waveform.
    Peaks((PathBuf, Option<u32>), Option<Peaks>),
    /// Voices cleaned up.
    Cleaned(Result<(), String>),
    /// What's inside a take (its Library item's id).
    StudioTakeParts(Id, Vec<Part>),
    /// A frame frozen (the clip, where, the still), a clip reversed (the file played backwards).
    /// (and the areas hidden on it, when it's a take's screen as it was shown)
    Frozen(Id, u64, Result<Media, String>, Option<Vec<(f32, f32, f32, f32)>>),
    Reversed(Id, Result<Media, String>),
    /// A medium's words.
    Transcript(Id, Result<lightair_render::speech::Transcript, String>),
    /// A proxy being made, and made (its original file).
    ProxyProgress(f32),
    /// A video's filmstrip.
    Strip((PathBuf, bool), Option<Arc<speed::Strip>>),
    Proxied(PathBuf, Result<(), String>),
    /// The looks' thumbnails made.
    Thumbs(Result<(), String>),
    /// The text styles' cards made (each style's picture, by index).
    TextCards(Vec<Option<PathBuf>>),
    /// The font picker's background work.
    Fonts(fonts::FontDone),
    /// Background swatches made (their keys).
    Swatches(Vec<u64>),
    /// A multicam lined up (the clips it was made from).
    Multicam(Result<Multicam, String>, Vec<Id>),
    /// Where each angle of the multicam sheet starts by sound (ms against the first).
    MulticamSound(Result<Vec<i64>, String>),
    /// Motion tracked: each point as it's found (with how far it's got), then them all.
    TrackPoint(lightair_render::tracking::TrackPoint, f32),
    Tracked(Result<Vec<lightair_render::tracking::TrackPoint>, String>),
    /// A clip being studied for stabilisation (how far it's got), then studied (the stretch), or
    /// why not (empty: stopped).
    /// Scenes being read (the clip, how far), and read.
    SceneProgress(Id, f32),
    Scenes(Id, Result<lightair_render::scenes::Scores, String>),
    Stabilising(Id, f32),
    /// A take camera being studied for where the person is (editor/camera_bg), and its end.
    CameraStudying(Id, f32),
    /// A medium's faces being studied for the looks (editor/face_study): how far; done.
    FacesStudying(Id, f32),
    FacesStudied(Id, Result<(), String>),
    /// A composition's thumbnails drawn (none: they couldn't be).
    CompStrip(u64, Option<Arc<speed::Strip>>),
    /// Face blur's: every face of a medium being found.
    BlurStudying(Id, f32),
    BlurStudied(Id, Result<(), String>),
    CameraStudied(Id, Result<(u64, u64), String>),
    Stabilised(Id, Result<(u64, u64), String>),
    /// A clip being studied for auto-reframe (how far it's got), then studied (the stretch), or
    /// why not (empty: stopped).
    Reframing(Id, f32),
    Reframed(Id, Result<(u64, u64), String>),
    /// The typing and idle stretches found in a take (or why not).
    SpedUp(Id, Result<Vec<lightair_render::speedup::Stretch>, String>),
    /// The ducking curve, worked out for a revision.
    Ducked(u64, Option<lightair_render::duck::DuckCurve>),
    /// A composition's folder changed on disk (saved by a person or an agent).
    CompositionChanged(PathBuf),
    /// A composition baked (its medium, the bake's file and key), or why not.
    Baked(Id, Result<(PathBuf, String), String>),
    /// The compositions' screens' background work (editor/comp_ui).
    Comp(comp_ui::CompDone),
    /// Every few seconds: compositions whose bakes are out of date are baked once the project
    /// has stopped changing.
    BakeTick,
    /// The player started waiting for a frame of this composition (a medium) that isn't in the
    /// frame cache (`Some`), or has it (`None`).
    Rendering(Option<Id>),
}

/// Where media being added go.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Put {
    /// At a time on the timeline.
    At(u64),
    /// At the main track's end.
    End,
    /// Only kept in the project (in the media panel), not on the timeline.
    Keep,
}

impl Put {
    /// At `t`, or the main track's end.
    fn at(t: Option<u64>) -> Put {
        t.map_or(Put::End, Put::At)
    }
}

/// A medium being dragged from the media panel.
#[derive(Clone)]
pub struct DraggedMedia {
    label: SharedString,
    source: MediaSource,
    /// Its picture (a thumbnail), or an icon (a symbol name, or an emoji to show as it is).
    thumb: Option<PathBuf>,
    icon: SharedString,
    /// Over the timeline, where its ghost shows instead.
    hidden: std::rc::Rc<std::cell::Cell<bool>>,
}

impl DraggedMedia {
    fn new(label: impl Into<SharedString>, source: MediaSource, thumb: Option<PathBuf>, icon: impl Into<SharedString>, hidden: &std::rc::Rc<std::cell::Cell<bool>>) -> Self {
        DraggedMedia { label: label.into(), source, thumb, icon: icon.into(), hidden: hidden.clone() }
    }
}

impl Render for DraggedMedia {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.hidden.get() {
            return div().into_any_element();
        }
        let icon = self.icon.clone();
        let symbol = icon.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        div()
            .flex()
            .items_center()
            .gap_2()
            .p_1p5()
            .pr_3()
            .max_w(px(280.))
            .rounded(px(8.))
            .bg(tok::bg_raised())
            .border_2()
            .border_color(tok::accent_primary())
            .shadow_lg()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(tok::text())
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .h(px(38.))
                    .rounded(px(5.))
                    .overflow_hidden()
                    .bg(tok::bg_canvas_well())
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|d| match &self.thumb {
                        Some(p) => d.child(img(p.clone()).size_full().object_fit(ObjectFit::Cover)),
                        None if symbol => d.child(ui::icon(&icon).size(px(18.)).text_color(tok::text_secondary())),
                        None => d.text_size(px(24.)).child(icon),
                    }),
            )
            .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(self.label.clone()))
            .into_any_element()
    }
}

/// Where a medium comes from.
#[derive(Clone)]
enum MediaSource {
    /// A Library item of the workspace.
    Item(Item),
    /// Already in the project (imported).
    Media(Id),
    /// Text or a shape (where it goes in the frame).
    Content(Content, Transform),
    /// One part of a take (where it was in the studio_take's scene).
    Part(Box<Part>),
    /// A block Lightair ships (its id): copied into the project when it's added.
    Block(String),
}

/// A drag on the timeline.
#[derive(Clone, Copy)]
enum Drag {
    Move { clip: Id, grab_ms: i64 },
    TrimStart(Id),
    TrimEnd(Id),
    /// The trim tools' drags (editor/trim): an edge rippled (its start edge or end), the cut
    /// after a clip rolled, a clip slipped or slid (from a time grabbed).
    Ripple { clip: Id, start: bool },
    Roll { left: Id },
    Slip { clip: Id, grab_ms: i64 },
    Slide { clip: Id, grab_ms: i64 },
    Scrub,
    /// A picked transition's grip, dragged along (its clip, which end, from a window x, its
    /// length then).
    TransitionEdge { clip: Id, right: bool, x: f32, from: u64 },
    /// The volume line, dragged up and down (from a window y, at a volume).
    Volume { clip: Id, y: f32, from: f32 },
    /// A clip's picked keys dragged along (from a window x).
    PickedKeys { clip: Id, x: f32 },
    /// A volume key's dot, dragged (from a window point, its time and level then, and the px a
    /// doubling is in that clip).
    VolumeKey { clip: Id, index: usize, x: f32, y: f32, at: u64, from: f32, half: f32 },
    /// A segment's bend handle (from a window y, its bend then; `rising`: the segment goes up).
    Bend { clip: Id, index: usize, y: f32, from: f32, rising: bool },
    /// A track's bottom edge: its height (from a window y, at a height).
    TrackHeight { track: usize, y: f32, from: f32 },
    /// A track moved by its header's ⋮⋮ (editor/track_ui): from its place, grabbed this far
    /// under its row's top.
    TrackMove { from: usize, grab: f32 },
    /// A zoom block on the zoom track (its studio_take, its place in the studio_take's zooms, the clip it's
    /// over).
    Zoom { media: Id, index: usize, clip: Id, part: zooms::ZoomPart },
    /// A stretch on the layouts track (its place in the canvas's layouts).
    Layout { index: usize, part: layouts::LayoutPart },
    /// A stretch picked by dragging across the Keys lane (from a time).
    Keys { anchor: u64 },
    /// A stretch picked along the Pointer lane, from a timeline time.
    PointerSel { from: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InspectorTab {
    /// A made picture's words or shape.
    Text,
    Video,
    Audio,
    Speed,
    Filter,
    Effects,
    Transition,
    Screen,
    /// Blend, key and masks (editor/compose).
    Compose,
    Animation,
    /// The frame around its picture (editor/frames).
    Frame,
    /// A composition clip's variables, problems, folder and bake (editor/comp_ui).
    Composition,
}

/// What the media panel shows: everything, or one kind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaFilter {
    All,
    Takes,
    Video,
    Sound,
    Pictures,
}

impl MediaFilter {
    /// A Library item of `kind` (its first file `path`) passes.
    fn item(self, kind: Kind, path: Option<&Path>) -> bool {
        let ext = path.and_then(|p| p.extension()).map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let sound = ["wav", "m4a", "mp3", "flac", "aac", "aif"].contains(&ext.as_str());
        let still = ["png", "jpg", "jpeg", "gif"].contains(&ext.as_str());
        match self {
            MediaFilter::All => true,
            MediaFilter::Takes => kind == Kind::StudioTake,
            MediaFilter::Video => kind != Kind::StudioTake && kind != Kind::Multitrack && !sound && !still,
            MediaFilter::Sound => kind == Kind::Multitrack || sound,
            MediaFilter::Pictures => still,
        }
    }

    fn medium(self, kind: MediaKind) -> bool {
        match self {
            MediaFilter::All => true,
            MediaFilter::Takes => false,
            MediaFilter::Video => kind == MediaKind::Video,
            MediaFilter::Sound => kind == MediaKind::Audio,
            MediaFilter::Pictures => kind == MediaKind::Image,
        }
    }
}

/// What the Looks panel shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftTab {
    Effects,
    Frames,
}

/// Pixels per second at zoom 1.
const PPS: f32 = 40.0;
const HEADER_W: f32 = 190.0;
const RULER_H: f32 = 26.0;
const VIDEO_H: f32 = 58.0;
const AUDIO_H: f32 = 44.0;
/// Empty room under the last track (two tracks' worth), to start a box in.
const SPARE_H: f32 = 2.0 * VIDEO_H;
/// The least a track is drawn, however far the track-height slider goes down.
const ROW_MIN: f32 = 20.0;

/// A sound's waveform (shared with the threads that read it).
type Peaks = Arc<Vec<f32>>;
/// One source of a waveform: a file, and which of its sound tracks.
type PeaksSource = (PathBuf, Option<u32>);
/// What the History panel's step names were worked out for: project, canvas, revision, undo and
/// redo steps.
type HistoryFor = (Id, Id, u64, usize, usize);
/// What a dragged medium's ghost was worked out for: revision, canvas, time, track, what's dragged.
type GhostFor = (u64, Id, Option<u64>, Option<usize>, SharedString);

/// A track's height on the timeline.
fn track_h(t: &lightair_render::sequence::Track) -> f32 {
    t.height.unwrap_or(if t.kind == TrackKind::Video { VIDEO_H } else { AUDIO_H })
}
const EDGE: f32 = 8.0;
/// A track at least this tall has its name on a line of its own in its header, over its controls.
const HEAD_ROWS_H: f32 = 38.0;
/// Where a fade's knob sits when there's no fade: clear of the clip's edge, which trims.
/// Where a picture clip's fade curves end (and their dots sit), from the clip's top (px).
/// A clip's header: its name across its whole width, the same height however tall the track
/// is; its pictures, waveform, volume line and fades are below it.
const CLIP_HEAD: f32 = 18.0;

pub struct EditSession {
    studio: Entity<Studio>,
    /// The window's layer under the UI (Windows: the player's frames are presented there).
    pub native: crate::native_preview::Shared,
    /// The model: project, canvas shown, picks, playhead, undo (`EditSession` derefs to it).
    model: model::Model,
    /// The workspace's Library, as the media panel lists it (read when it changes).
    library: Vec<Item>,
    library_seen: Option<u64>,
    /// The Library items' thumbnails that are there (looked for as the Library is read).
    library_thumbs: std::collections::HashMap<Id, Option<PathBuf>>,
    /// A canvas's name being typed in its tab.
    canvas_naming: Option<(Id, Entity<InputState>)>,
    /// The project when a drag began (its undo step).
    drag_before: Option<Version>,
    /// The main track was end to end when the drag began (the magnet closes what it opens).
    drag_packed: bool,
    renderer: Arc<Mutex<Option<SequenceRenderer>>>,
    /// The sequence as last changed, for the renderer to studio_take before its next frame (it may be
    /// busy, or still being made, when the change happens).
    pending: Arc<Mutex<Pending>>,
    /// The frame being shown, and the one before it (freed from the GPU when the next comes).
    retired: Option<Picture>,
    /// The player's size in pixels (measured as it's drawn) and the preview size asked for.
    player_px: std::rc::Rc<std::cell::Cell<(f32, f32)>>,
    preview_box: Option<(u32, u32)>,
    /// The player's place in the window; the pictures in the frame shown; a drag on it; the
    /// centre lines pulling (x, y); drawing a box to hide.
    player_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// The Scopes panel's state and its link to the player's renderer (editor/scopes).
    scopes: scopes::ScopesState,
    placed: Vec<lightair_render::seqrender::Placed>,
    stage_drag: Option<stage::StageDrag>,
    guides: (bool, bool),
    hiding: bool,
    /// A medium being transcribed; words marked to cut (clip, source start, end).
    transcribing: Option<Id>,
    marked: Vec<(Id, u64, u64)>,
    /// A voice-over being recorded.
    recorder: Option<voiceover::Recorder>,
    /// A box being dragged to pick clips.
    marquee: Option<select::Marquee>,
    /// The timeline's tool; its switches (snapping, linkage, the
    /// preview axis) and the moment under the pointer; clips copied; the zoom slider.
    tool: tools::Tool,
    snapping: bool,
    /// What a drag last snapped to (its time and what it is), and ⌘ held: no snapping for this drag.
    snap_hit: std::cell::RefCell<Option<(u64, String)>>,
    snap_off: bool,
    /// The clip being dragged was taken with ⌥: its linked clips stay put.
    drag_alone: bool,
    /// The zoom picked: on the zoom track (`Id::nil()`, its place in the canvas's zooms), or on a
    /// take's screen (its clip, its place in the clip's).
    zoom_sel: Option<(Id, usize)>,
    /// The stretch picked on the Keys lane (timeline ms).
    keys_sel: Option<(u64, u64)>,
    /// The stretch picked on the layouts track (its place in the canvas's layouts).
    layout_sel: Option<usize>,
    axis: bool,
    hover: Option<u64>,
    clipboard: Vec<tools::Copied>,
    zoom_bar: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// How tall the tracks are drawn, as a share of their own heights (the track-height
    /// slider; the view only, not the project), and that slider's place.
    rows_zoom: f32,
    rows_bar: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// Which zoom slider is being dragged.
    zoom_dragging: Option<tools::ZoomBar>,
    /// A number field being dragged or typed (crate::number_field), and the project before a
    /// drag (its one undo step).
    number_fields: crate::number_field::Fields<EditSession>,
    /// The studio_take opened in the media panel (its parts shown), and takes' parts read so far.
    opened_studio_take: Option<Item>,
    studio_take_parts: std::collections::HashMap<Id, Option<Vec<Part>>>,
    /// Sound while scrubbing: on, and the snippet playing (when it began).
    scrub_audio: bool,
    scrub: Option<(speaker::Speaker, std::time::Instant)>,
    /// Where the last scrub sound was taken from.
    scrub_at: Option<u64>,
    /// Where something dragged over the timeline would land; and the dragged card hidden
    /// meanwhile (it's on the timeline as the ghost).
    ghost: Option<ghost::Ghost>,
    drag_hidden: std::rc::Rc<std::cell::Cell<bool>>,
    preview: Option<Picture>,
    wanted: Option<u64>,
    busy: bool,
    playing: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The player's sound, while it plays.
    speaker: Option<speaker::Speaker>,
    /// The export panel, when open; and the text fields of it and of the project's settings.
    export_panel: Option<export::ExportPanel>,
    fields: export::Fields,
    note: Option<SharedString>,
    /// A raw recording's guests' files on their way (editor/guest_files).
    arrivals: guest_files::Arrivals,
    /// Files that can't be read: the import's note, the project's files checked.
    cant_read: cant_read::CantRead,
    /// Timeline zoom (× PPS) and scroll (ms at the left edge; how far down the tracks are, px).
    zoom: f32,
    scroll_ms: f32,
    scroll_y: f32,
    drag: Option<Drag>,
    timeline_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// The inspector's tab row: its scroll, and the tab last brought into view.
    tab_scroll: ScrollHandle,
    tab_in_view: std::cell::Cell<Option<usize>>,
    /// The media panel's list, as last laid out: its cards share its width.
    media_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// Where the timeline was right-pressed (for its menu's Paste here).
    menu_at: Option<u64>,
    tab: InspectorTab,
    left: LeftTab,
    /// The looks' thumbnails; the Animation tab's slot (in, out, combo).
    thumbs: grids::Thumbs,
    backgrounds: backgrounds::Backgrounds,
    /// The Looks panel's search (made once: it needs the window), its scroll (the category chips
    /// scroll it), and its width as last laid out (two cards a row when it's narrow).
    looks_search: Option<Entity<InputState>>,
    looks_scroll: ScrollHandle,
    looks_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// The Frame tab's own colours shown; the browser frame's address being typed.
    frame_colours: bool,
    frame_address: Option<(Id, Entity<InputState>)>,
    anim_slot: lightair_render::thumbs::Slot,
    /// The selected text clip's words, being edited, and the sequence before typing began.
    text_edit: Option<(Id, Entity<InputState>)>,
    /// A text clip's words being typed on the canvas (a double-click on it), and its field.
    canvas_text: Option<(Id, Entity<gpui_kit::component::input::TextareaState>)>,
    /// The Text panel's style cards, its search (made once: it needs the window) and scroll
    /// (its kind chips scroll it).
    text_cards: text_styles::Cards,
    text_search: Option<Entity<InputState>>,
    text_scroll: ScrollHandle,
    text_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// The inspector's font picker.
    fonts: fonts::FontPicker,
    text_before: Option<Version>,
    captioning: bool,
    downloading: bool,
    /// Waveforms by file (`None`: being read).
    peaks: std::collections::HashMap<(PathBuf, Option<u32>), Option<Peaks>>,
    /// Clips being studied for stabilisation, and those that couldn't be (`stabilise.rs`).
    stabilising: stabilise::Stabilising,
    /// Take cameras' backgrounds being studied (editor/camera_bg).
    camera_bg: camera_bg::CameraBg,
    /// The faces studied for the looks (editor/face_study).
    face_studies: face_study::FaceStudies,
    /// The same, for Face blur (every face in the picture).
    blur_studies: face_study::FaceStudies,
    /// The Copy to another shape sheet, and the clips being studied to follow their subject (`reframe.rs`).
    reframing: reframe::Reframing,
    /// Speed up typing and idle (`speedup.rs`).
    speedup: speedup::Speedup,
    /// The Highlights panel: moments found in a stream recording (`highlights.rs`).
    highlights: highlights::Highlights,
    cleaning: bool,
    /// The proxy being made (its medium's name, how far), and files whose proxy failed.
    proxying: Option<(SharedString, f32)>,
    proxy_failed: Vec<PathBuf>,
    /// Filmstrips by file (`None`: being read).
    /// (with `true`: its faces hidden, for clips with Face blur on)
    strips: std::collections::HashMap<(PathBuf, bool), Option<Arc<speed::Strip>>>,
    /// Frames shown while playing, and when the first was (for measuring).
    shown: u64,
    shown_since: Option<std::time::Instant>,
    /// Playback quality and the dropped-frame readout (editor/playback).
    playback: playback::Playback,
    /// The Pointer lane's picked stretch (editor/pointer_lane).
    pointer_lane: pointer_lane::PointerLane,
    /// The Media panel's picks and the facts asked for (editor/media_list).
    media_list: media_list::MediaList,
    /// Media › Proxies…: its sheet and the queue's state (editor/proxies).
    proxy_q: proxies::Queue,
    /// File › Collect Files…: its sheet (editor/collect).
    collect: Option<collect::Collect>,
    /// File › Versions… and the automatic backups (editor/versions).
    versions: versions::Versions,
    naming: Option<(Option<Id>, Entity<InputState>)>,
    watching: bool,
    /// The moment last sought and when, until its picture comes (`LIGHTAIR_UI_FRAMES`).
    sought: Option<(u64, std::time::Instant)>,
    /// The canvas is in a window of its own (its tab's menu or the Window menu put it there, as
    /// Live's).
    pub canvas_away: bool,
    /// The meters: each track's level and the master's while playing.
    levels: std::collections::HashMap<Id, (f32, f32)>,
    master_level: (f32, f32),
    /// The loudness measured (of a revision), and being measured.
    measured: Option<mixer::Measured>,
    measuring: bool,
    /// A mixer fader being dragged; the track effect whose settings show in its strip.
    open_fx: Option<Id>,
    /// The Editor's mixer: Live's (`crate::mixer`) over the project's sound, its GPUI meters,
    /// and the project's sound as it last showed it.
    mixer: Option<(Entity<crate::mixer::MixerPanel>, Entity<crate::mixer::MeterOverlay>)>,
    mix_cache: std::cell::RefCell<mix_doc::MixCache>,
    /// The track whose + in the mixer asked for an effect (the picker shows beside the strips).
    mixer_adding: Option<Id>,
    /// Follow the speaker being worked out (the layouts inspector says so).
    follow_busy: std::cell::Cell<bool>,
    /// The Layout maker, open (editor/layout_maker).
    layout_maker: Option<layout_maker::Maker>,
    /// The transition picked on the timeline (the clip after its cut).
    picked_transition: Option<Id>,
    /// The tracks picked by their headers (editor/track_ui): the Inspector shows the last.
    picked_tracks: Vec<Id>,
    /// A track's name being typed (editor/track_ui).
    track_rename: Option<track_ui::TrackRename>,
    /// A track being moved by its ⋮⋮: where the pointer is, and the rows' shifts.
    track_move: track_ui::TrackMove,
    /// The Inspector's effects: the row open, the catalogue, what's copied (editor/fx_inspector).
    fx: fx_inspector::FxState,
    /// The sound Track Inspector's strip: the Mixer's, showing one track (editor/track_ui).
    #[allow(clippy::type_complexity)]
    track_strip: std::cell::RefCell<Option<(Id, Entity<crate::mixer::MixerPanel>, Entity<crate::mixer::MeterOverlay>)>>,
    /// A transition held over the timeline from the Looks panel (editor/trans_ui).
    trans_ghost: std::cell::Cell<Option<trans_ui::TransGhost>>,
    /// The preview comes from a drag being held (not from the check driver).
    trans_held: std::cell::Cell<bool>,
    /// The Transitions panel: only the starred ones, and the starred ones (read from Settings
    /// once).
    trans_only_favs: std::cell::Cell<bool>,
    trans_favs: std::cell::RefCell<Option<Vec<TransitionKind>>>,
    /// The Transitions panel's search, scroll and width.
    trans_search: Option<Entity<gpui_kit::component::input::InputState>>,
    trans_scroll: ScrollHandle,
    trans_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// The transitions' previews on the project's own cut (by kind: the cut's key and its
    /// frames), and the ones being made.
    trans_own: std::collections::HashMap<TransitionKind, (String, Vec<std::path::PathBuf>)>,
    trans_own_making: Vec<String>,
    /// Picked keys on the timeline: a clip's, ms from its start (editor/clip_keys).
    key_pick: Option<(Id, Vec<u64>)>,
    /// The clip as it was when its picked keys began to be dragged.
    key_drag_from: Option<lightair_render::sequence::Clip>,
    /// Where the pointer last was in a drag (window x).
    last_drag_x: Option<f32>,
    /// The export's YouTube upload (editor/publish).
    yt: publish::YouTubeUi,
    /// Services: their keys, the ask before sound is sent, speakers (editor/connections).
    conn: connections::ConnUi,
    /// The Voice-over sheet (editor/voice_text).
    vt: voice_text::VoiceUi,
    /// Playing goes round, between the in and out marks (or the whole canvas).
    looping: bool,
    /// J/K/L: shuttling (its speed, from where and when), K held down, and which shuttle is the
    /// latest (its frames stop when another starts).
    shuttle: Option<frame_time::Shuttle>,
    k_held: bool,
    shuttle_gen: u64,
    /// The source viewer, patching and targets (editor/source).
    src: source::SourceUi,
    /// Settings › Editor's "Camera layouts lane" (editor/layouts).
    layouts_lane: layouts::LayoutsLane,
    /// The lanes tray: folded per project, its lanes' height easing (editor/lanes_tray).
    lanes_tray: lanes_tray::LanesTray,
    /// The media panel's search (made when it first shows) and the kind it shows.
    media_search: Option<Entity<InputState>>,
    media_kind: MediaFilter,
    /// A mask's shape being drawn on the canvas; the key whose curve shows (its clip and
    /// properties).
    drawing: Option<compose::Drawing>,
    curve_of: Option<(Id, Vec<String>)>,
    /// The Adjust tab's grading controls (a wheel or a curve point held, the curve shown).
    grade_ui: grade::GradeUi,
    lut_ui: luts::LutUi,
    /// A clip's motion being tracked (the box put, tracking, or tracked).
    tracking: Option<tracking::Tracking>,
    /// How far the inspector's sections are scrolled.
    inspector_scroll: ScrollHandle,
    /// The take look's folded sections that are open (`take_look.rs`).
    look_open: std::collections::HashSet<&'static str>,
    /// What the inspector last showed (another thing picked: it starts at the top).
    inspector_for: Option<Id>,
    /// The canvas's ducking curve (worked out on a thread after a change).
    duck: ducking::DuckState,
    /// A marker's name being typed (its time); a new bin or a medium's tags being typed.
    markers_ui: markers::Ui,
    /// Detect Scenes' popover (editor/scenes).
    scenes: Option<scenes::Scenes>,
    /// Make Multicam Clip's sheet (editor/multicam_sheet).
    multicam_sheet: Option<multicam_sheet::Sheet>,
    /// The Transcript panel's search, scope and marks.
    transcript_ui: transcript_panel::Ui,
    media_naming: Option<(Id, bool, Entity<InputState>)>,
    /// The History panel's step names, and what they were worked out for (project, canvas,
    /// revision, undo and redo steps).
    history_names: Option<(HistoryFor, Vec<SharedString>)>,
    /// Studio takes' looks as last read or saved, by file (for a revision of the project).
    looks_read: std::cell::RefCell<(u64, std::collections::HashMap<PathBuf, Edit>)>,
    /// How many large videos have their proxy, for a revision (forgotten when one is made).
    proxies_made: std::cell::Cell<Option<(u64, usize)>>,
    /// The sequence changed by a drag since the renderer was last given it.
    seq_stale: bool,
    /// What the renderer was last told of the zooms (hidden while a zoom's region is set).
    player_zooms_hidden: bool,
    player_clip_zooms_hidden: Option<Id>,
    /// "Zoom and clicks", the panel of a take's screen (`crate::zoom_clicks`).
    zoom_clicks: crate::zoom_clicks::State<EditSession>,
    /// Composition clips' thumbnails by what they draw (`None`: being drawn), and which each clip
    /// shows (editor/speed).
    comp_strips: std::collections::HashMap<u64, Option<Arc<speed::Strip>>>,
    comp_strip_of: std::collections::HashMap<Id, u64>,
    /// Which of those a scene's clip shows (editor/scene_view).
    scene_strip_of: std::collections::HashMap<Id, u64>,
    /// The scenes' strips asked for last, which asking that was (an earlier one stops), and the room
    /// there was for them.
    scene_strips_asked: Vec<u64>,
    scene_strips_run: Arc<std::sync::atomic::AtomicU64>,
    /// Held by the thread drawing them: one at a time.
    scene_strips_turn: Arc<std::sync::Mutex<()>>,
    scene_rooms_for: u64,
    /// How the show's timeline was zoomed and scrolled before a scene of it was opened.
    scene_view: Vec<(f32, f32)>,
    /// Thumbnails wait while this is set (the player playing or making a frame, an export
    /// rendering).
    strips_wait: Arc<std::sync::atomic::AtomicBool>,
    /// What the timeline's clips want read (waveforms, filmstrips, checks) was asked for this
    /// (project, canvas, revision).
    wants_for: Option<(Id, Id, u64)>,
    /// Clips' waveforms of several sources, added together, by their sources.
    combined_peaks: std::cell::RefCell<std::collections::HashMap<Vec<PeaksSource>, Peaks>>,
    /// Where a dragged medium's ghost was last worked out for (revision, canvas, time, track,
    /// what's dragged).
    ghost_key: Option<GhostFor>,
    /// The compositions' screens' state (editor/comp_ui).
    comp: comp_ui::CompUi,
    tx: Told,
    rx: mpsc::Receiver<Done>,
    /// Rings when something was told ([`Told`]); the watch loop's, once it runs.
    bell: Option<futures_channel::mpsc::UnboundedReceiver<()>>,
    /// The Editor is the place on screen.
    pub in_view: bool,
    /// When every panel that follows the playhead was last told to.
    told_all: std::time::Instant,
    _subscriptions: Vec<Subscription>,
}

/// A clip on the timeline no wider than this shows nothing of its header (its border and the header's
/// padding take it all).
const UNSEEN_W: f32 = 10.0;

/// Where the Editor's threads tell it what they did: each word wakes the Editor, so a picture shows
/// when it's made, and nothing looks for one while there's none.
#[derive(Clone)]
pub(crate) struct Told {
    tx: mpsc::Sender<Done>,
    bell: futures_channel::mpsc::UnboundedSender<()>,
    /// Rung and not yet answered.
    rung: Arc<std::sync::atomic::AtomicBool>,
}

impl Told {
    fn new() -> (Told, mpsc::Receiver<Done>, futures_channel::mpsc::UnboundedReceiver<()>) {
        let (tx, rx) = mpsc::channel();
        let (bell, rings) = futures_channel::mpsc::unbounded();
        (Told { tx, bell, rung: Default::default() }, rx, rings)
    }

    fn send(&self, done: Done) -> Result<(), mpsc::SendError<Done>> {
        self.tx.send(done)?;
        if !self.rung.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let _ = self.bell.unbounded_send(());
        }
        Ok(())
    }

    /// The next ring is heard again (before what was told is read, so nothing told is missed).
    fn heard(&self) {
        self.rung.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// A canvas's sequence with the project's media, owned (for the threads that read it).
#[derive(Clone)]
struct Owned {
    media: Vec<Media>,
    seq: Sequence,
    /// The project's compound clips' sequences (what its compound clips play).
    compounds: Vec<Canvas>,
    /// The project's multicams (what its multicam cuts play).
    multicams: Vec<Multicam>,
    /// The project's variables and their values now (bindings and `{{ }}` are filled with them).
    variables: Vec<lightair_render::sequence::Variable>,
    values: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Owned {
    fn view(&self) -> SeqRef<'_> {
        SeqRef::new(&self.media, &self.seq)
            .with_compounds(&self.compounds)
            .with_multicams(&self.multicams)
            .with_values(&self.variables, &self.values)
    }
}

/// The project as it was at one undo step: its media and every canvas (and which canvas the
/// change was on, shown again when it's undone). The history keeps it as a [`steps::Step`],
/// whose parts are shared with the step before it where they're the same.
#[derive(Clone, PartialEq)]
struct Version {
    media: Vec<Media>,
    proxies: bool,
    canvases: Vec<Canvas>,
    /// Compound clips' sequences (not shown as tabs).
    compounds: Vec<Canvas>,
    multicams: Vec<Multicam>,
    /// The project's variables and their values (the Variables panel's changes are undone too).
    variables: Vec<lightair_render::sequence::Variable>,
    values: std::collections::BTreeMap<String, serde_json::Value>,
    canvas: Id,
    /// Files outside the project the step changed (a composition's page, by its inner lanes):
    /// put back as they were on undo, as they were made on redo.
    files: Vec<FileEdit>,
}

/// A file a step changed: its text before and after.
#[derive(Clone, PartialEq)]
struct FileEdit {
    path: PathBuf,
    before: String,
    after: String,
    /// What the History panel calls the step ("Moved #title").
    name: String,
}

/// What the renderer is to studio_take before its next frame.
#[derive(Default)]
struct Pending {
    /// The canvas's last change, if it hasn't been taken.
    seq: Option<Owned>,
    /// The most the player shows (always set: the player's frames are BGRA previews).
    preview: Option<(u32, u32)>,
    /// The player draws without the zooms (a zoom's region is being set on the whole picture).
    zooms_hidden: bool,
    /// And without those of this clip (one of a screen's own is being set on it).
    clip_zooms_hidden: Option<Id>,
    /// Large videos through their proxies (the project's setting).
    proxies: bool,
    /// The player's pictures at this share of its size (the playback quality).
    scale: f32,
}

/// The renderer brought up to the sequence's last change and the player's size.
fn catch_up(r: &mut SequenceRenderer, pending: &Mutex<Pending>) {
    let mut p = pending.lock().unwrap();
    if let Some(mut o) = p.seq.take() {
        if p.zooms_hidden {
            o.seq.zooms.clear();
            for m in &mut o.media {
                m.zooms = Some(Vec::new());
            }
        }
        if let Some(clip) = p.clip_zooms_hidden
            && let Some(c) = o.seq.clip_mut(clip)
        {
            c.zooms.clear();
        }
        let _ = r.set(o.view());
    }
    r.set_proxies(p.proxies);
    let scale = p.scale.clamp(0.1, 1.0);
    r.set_preview(p.preview.map(|(w, h)| if scale < 1.0 { (((w as f32 * scale) as u32).max(160), ((h as f32 * scale) as u32).max(90)) } else { (w, h) }));
}

/// Preview sizes, smallest first: the player gets the first that covers it.
const PREVIEW_BOXES: [(u32, u32); 5] = [(640, 360), (960, 540), (1280, 720), (1920, 1080), (2560, 1440)];

/// A frame the player shows: an image, or (macOS) the IOSurface the renderer drew into, or
/// (Windows) a frame of this size presented under the UI (the window's player visual).
#[derive(Clone)]
enum Picture {
    Image(Arc<RenderImage>),
    #[cfg(target_os = "macos")]
    Surface(lightair_render::surface::Frame),
    #[cfg_attr(not(windows), allow(dead_code))]
    Presented((u32, u32)),
}

impl Picture {
    fn of(shown: lightair_render::seqrender::Shown, size: (u32, u32)) -> Option<Picture> {
        match shown {
            lightair_render::seqrender::Shown::Pixels(p) => image_of(p, size).map(Picture::Image),
            #[cfg(target_os = "macos")]
            lightair_render::seqrender::Shown::Surface(f) => Some(Picture::Surface(f)),
            #[cfg(windows)]
            lightair_render::seqrender::Shown::Presented => Some(Picture::Presented(size)),
        }
    }

    fn element(self) -> AnyElement {
        match self {
            Picture::Image(i) => img(ImageSource::Render(i)).absolute().size_full().object_fit(ObjectFit::Contain).into_any_element(),
            #[cfg(target_os = "macos")]
            Picture::Surface(f) => surface(f.0).absolute().size_full().object_fit(ObjectFit::Contain).into_any_element(),
            // drawn under the UI: the player is left clear over it
            Picture::Presented(_) => div().into_any_element(),
        }
    }
}

/// A preview frame (BGRA, as the renderer makes them for the player) as an image.
fn image_of(bgra: Vec<u8>, size: (u32, u32)) -> Option<Arc<RenderImage>> {
    if bgra.is_empty() {
        return None;
    }
    let buffer = image::RgbaImage::from_raw(size.0, size.1, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

/// "0:12.4": minutes, seconds and tenths (a snap chip).
fn tenths(ms: u64) -> String {
    format!("{}:{:04.1}", ms / 60_000, (ms % 60_000) as f32 / 1000.0)
}

fn short(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

/// The media a Library item gives (probing its files): one per video or sound.
/// A studio_take item's folder.
fn studio_take_folder(item: &Item) -> Option<PathBuf> {
    item.files.iter().find_map(|f| f.path.parent().filter(|p| lightair_store::recordings::is_raw_folder(p)).map(Path::to_path_buf))
}

/// A Library item as what goes on the timeline: a studio_take as its layers (the screen with its
/// look, the scene's other layers where they were, each recorded mixer track's sound).
fn media_of(item: &Item) -> Vec<Part> {
    if item.kind == Kind::StudioTake {
        let folder = studio_take_folder(item);
        let mut parts = folder.as_deref().map(Media::studio_take_layout).unwrap_or_default();
        // its remote guests' own files, those still coming among them (lightair_render::guests)
        parts.extend(folder.as_deref().map(lightair_render::guests::guest_parts).unwrap_or_default());
        for p in parts.iter_mut() {
            if let Some(m) = &mut p.media {
                m.name = if m.fills_frame() { item.title.clone() } else { format!("{} · {}", item.title, p.name) };
                m.item = Some(item.id);
            }
        }
        return parts;
    }
    let playable = |p: &Path| {
        p.exists()
            && p.extension().is_some_and(|e| {
                ["mp4", "mov", "mkv", "m4v", "wav", "m4a", "mp3", "flac", "aac", "png", "jpg", "jpeg", "gif"].iter().any(|x| e.eq_ignore_ascii_case(x))
            })
    };
    let files: Vec<&ItemFile> = item.files.iter().filter(|f| playable(&f.path)).collect();
    let sound_only = |p: &Path| p.extension().is_some_and(|e| ["wav", "m4a", "mp3", "flac", "aac"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    // a recording of several canvases: the first picture; a multitrack set: every file
    let picture = files.iter().find(|f| !sound_only(&f.path)).copied();
    let pick: Vec<&ItemFile> = match (item.kind, picture) {
        (Kind::Multitrack, _) | (_, None) => files.clone(),
        (_, Some(p)) => vec![p],
    };
    // a recording's mixer tracks recorded beside it (multitrack): with it, each on its own
    let track_files: Vec<&ItemFile> = if item.kind != Kind::Multitrack && picture.is_some() { files.iter().filter(|f| sound_only(&f.path)).copied().collect() } else { Vec::new() };
    let mut out: Vec<Part> = pick
        .into_iter()
        .filter_map(|f| {
            let mut m = Media::from_file(&f.path).ok()?;
            m.item = Some(item.id);
            if item.kind != Kind::Multitrack {
                m.name = item.title.clone();
            }
            Some(Part::of(m))
        })
        .collect();
    // whose sound each is: the recording's multitrack sidecar says
    let sidecar: serde_json::Value = item
        .files
        .iter()
        .find(|f| f.path.to_string_lossy().ends_with(".multitrack.json"))
        .and_then(|f| std::fs::read(&f.path).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let named = |path: &Path| -> Option<String> {
        let file = path.file_name()?.to_string_lossy().into_owned();
        sidecar["tracks"].as_array()?.iter().find(|t| t["file"].as_str() == Some(file.as_str()))?["name"].as_str().map(String::from)
    };
    // a remote guest's sound as heard on the call: theirs (their own recording replaces it)
    let call_of = |path: &Path| -> Option<String> {
        let file = path.file_name()?.to_string_lossy().into_owned();
        sidecar["tracks"].as_array()?.iter().find(|t| t["file"].as_str() == Some(file.as_str()))?["guest"].as_str().map(String::from)
    };
    for f in track_files {
        if let Ok(mut m) = Media::from_file(&f.path) {
            // (recordings from before the sidecar said: only the file's name, "… - Mic.wav")
            let track_file = named(&f.path).unwrap_or_else(|| m.name.rsplit(" - ").next().unwrap_or(&m.name).to_string());
            m.name = format!("{} · {track_file}", item.title);
            m.item = Some(item.id);
            if let Some(key) = call_of(&f.path) {
                m.set_call_of(&key);
            }
            out.push(Part::of(m));
        }
    }
    // its remote guests' own voices (recorded on their side, arriving beside it), each on a track
    // of its own at its time; their sound as heard on the call is muted once theirs is here
    if item.kind == Kind::Recording
        && let Some(p) = picture
    {
        for mut part in lightair_render::guests::guest_voice_parts(&p.path.with_extension("")) {
            if let Some(m) = &mut part.media {
                m.name = format!("{} · {}", item.title, m.name);
                m.item = Some(item.id);
            }
            out.push(part);
        }
    }
    if out.len() > 1 && out.iter().skip(1).all(|p| p.media.as_ref().is_some_and(|m| m.kind == MediaKind::Audio)) {
        // the mixer tracks are apart: the picture's own sound (their mix) kept, but quiet
        out[0].mute_own_sound = true;
    }
    out
}

fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Recording => "video",
        Kind::StudioTake => "mouse-pointer-2",
        Kind::Clip => "scissors",
        Kind::Multitrack => "audio-lines",
        Kind::Export => "film",
    }
}

impl std::ops::Deref for EditSession {
    type Target = model::Model;

    fn deref(&self) -> &model::Model {
        &self.model
    }
}

impl std::ops::DerefMut for EditSession {
    fn deref_mut(&mut self) -> &mut model::Model {
        &mut self.model
    }
}

impl EditSession {
    pub fn new(studio: Entity<Studio>) -> Self {
        let (tx, rx, bell) = Told::new();
        compositions::start_watcher(tx.clone());
        // cleaned voices are kept with the app's data
        lightair_render::sound::set_cache(lightair_platform::paths::data_dir().join("cache").join("sound"));
        // the fonts text draws with (the system's, Lightair's own and those downloaded), loaded
        // off this thread
        std::thread::spawn(|| {
            lightair_preview::set_downloaded_fonts(lightair_platform::paths::data_dir().join("cache").join("fonts").join("files"));
            lightair_preview::install_fonts();
        });
        EditSession {
            studio,
            native: Default::default(),
            model: model::Model::default(),
            library: Vec::new(),
            library_seen: None,
            library_thumbs: Default::default(),
            canvas_naming: None,
            drag_before: None,
            drag_packed: false,
            renderer: Arc::new(Mutex::new(None)),
            pending: Arc::new(Mutex::new(Pending { seq: None, preview: Some(PREVIEW_BOXES[2]), zooms_hidden: false, clip_zooms_hidden: None, proxies: true, scale: 1.0 })),
            retired: None,
            player_px: Default::default(),
            preview_box: Some(PREVIEW_BOXES[2]),
            player_bounds: Default::default(),
            scopes: scopes::ScopesState::new(),
            placed: Vec::new(),
            stage_drag: None,
            guides: (false, false),
            hiding: false,
            transcribing: None,
            marked: Vec::new(),
            recorder: None,
            marquee: None,
            tool: tools::Tool::Select,
            snapping: true,
            snap_hit: std::cell::RefCell::new(None),
            snap_off: false,
            drag_alone: false,
            zoom_sel: None,
            keys_sel: None,
            layout_sel: None,
            axis: false,
            hover: None,
            clipboard: Vec::new(),
            zoom_bar: Default::default(),
            rows_zoom: 1.0,
            rows_bar: Default::default(),
            zoom_dragging: None,
            number_fields: Default::default(),
            opened_studio_take: None,
            studio_take_parts: Default::default(),
            scrub_audio: true,
            scrub: None,
            scrub_at: None,
            ghost: None,
            drag_hidden: Default::default(),
            preview: None,
            wanted: None,
            busy: false,
            playing: None,
            speaker: None,
            export_panel: None,
            fields: Default::default(),
            note: None,
            cant_read: Default::default(),
            arrivals: Default::default(),
            zoom: 1.0,
            scroll_ms: 0.0,
            scroll_y: 0.0,
            drag: None,
            timeline_bounds: Default::default(),
            tab_scroll: ScrollHandle::new(),
            tab_in_view: Default::default(),
            media_bounds: Default::default(),
            menu_at: None,
            tab: InspectorTab::Video,
            left: LeftTab::Frames,
            thumbs: grids::Thumbs::new(),
            backgrounds: backgrounds::Backgrounds::new(),
            looks_search: None,
            looks_scroll: ScrollHandle::new(),
            looks_width: std::rc::Rc::new(std::cell::Cell::new(300.0)),
            frame_colours: false,
            frame_address: None,
            anim_slot: lightair_render::thumbs::Slot::In,
            text_edit: None,
            canvas_text: None,
            text_cards: text_styles::Cards::new(),
            text_search: None,
            text_scroll: ScrollHandle::new(),
            text_width: std::rc::Rc::new(std::cell::Cell::new(300.0)),
            fonts: fonts::FontPicker::new(),
            text_before: None,
            captioning: false,
            downloading: false,
            peaks: Default::default(),
            stabilising: Default::default(),
            camera_bg: Default::default(),
            face_studies: Default::default(),
            blur_studies: Default::default(),
            reframing: Default::default(),
            speedup: Default::default(),
            highlights: Default::default(),
            cleaning: false,
            proxying: None,
            proxy_failed: Vec::new(),
            strips: Default::default(),
            comp_strips: Default::default(),
            comp_strip_of: Default::default(),
            scene_strip_of: Default::default(),
            scene_strips_asked: Vec::new(),
            scene_strips_run: Default::default(),
            scene_strips_turn: Default::default(),
            scene_rooms_for: 0,
            scene_view: Vec::new(),
            strips_wait: Default::default(),
            shown: 0,
            shown_since: None,
            playback: Default::default(),
            pointer_lane: Default::default(),
            media_list: Default::default(),
            proxy_q: Default::default(),
            collect: None,
            versions: Default::default(),
            naming: None,
            watching: false,
            sought: None,
            canvas_away: false,
            levels: Default::default(),
            master_level: (0.0, 0.0),
            measured: None,
            measuring: false,
            mixer: None,
            mix_cache: Default::default(),
            mixer_adding: None,
            follow_busy: Default::default(),
            layout_maker: None,
            picked_transition: None,
            picked_tracks: Vec::new(),
            track_rename: None,
            track_move: Default::default(),
            fx: Default::default(),
            track_strip: Default::default(),
            trans_ghost: Default::default(),
            trans_held: Default::default(),
            trans_only_favs: Default::default(),
            trans_favs: Default::default(),
            trans_search: None,
            trans_scroll: ScrollHandle::new(),
            trans_width: Default::default(),
            trans_own: Default::default(),
            trans_own_making: Vec::new(),
            key_pick: None,
            key_drag_from: None,
            last_drag_x: None,
            yt: Default::default(),
            conn: Default::default(),
            vt: Default::default(),
            open_fx: None,
            looping: false,
            shuttle: None,
            k_held: false,
            shuttle_gen: 0,
            src: Default::default(),
            layouts_lane: Default::default(),
            lanes_tray: Default::default(),
            media_search: None,
            media_kind: MediaFilter::All,
            markers_ui: Default::default(),
            scenes: None,
            multicam_sheet: None,
            transcript_ui: Default::default(),
            drawing: None,
            curve_of: None,
            grade_ui: grade::GradeUi::default(),
            lut_ui: luts::LutUi::default(),
            tracking: None,
            inspector_scroll: ScrollHandle::new(),
            look_open: Default::default(),
            inspector_for: None,
            duck: ducking::DuckState::default(),
            media_naming: None,
            history_names: None,
            looks_read: Default::default(),
            proxies_made: Default::default(),
            seq_stale: false,
            player_zooms_hidden: false,
            player_clip_zooms_hidden: None,
            zoom_clicks: Default::default(),
            wants_for: None,
            combined_peaks: Default::default(),
            ghost_key: None,
            comp: Default::default(),
            tx,
            rx,
            bell: Some(bell),
            in_view: false,
            told_all: std::time::Instant::now(),
            _subscriptions: Vec::new(),
        }
    }

    /// Shown: the workspace's last project opens (the workspace may have changed since).
    pub fn show(&mut self, cx: &mut Context<Self>) {
        let ws = self.studio.read(cx).workspace_dir();
        if ws != self.workspace {
            self.stop(cx);
            self.workspace = ws.clone();
            self.project = None;
            self.preview = None;
            self.library_seen = None;
            *self.renderer.lock().unwrap() = None;
            if let Some(ws) = &ws
                && let Some(last) = Project::list(ws).first()
            {
                self.open_project(last.id, cx);
            }
        }
        self.watch(cx);
        self.want_thumbs();
        cx.notify();
    }

    /// A Library item, added at the end of the open project (a new one if none is open).
    pub fn add_item(&mut self, id: Id, cx: &mut Context<Self>) {
        self.show(cx);
        let Some(ws) = &self.workspace else { return };
        if let Some(item) = Index::load(ws).get(id).cloned() {
            self.add(MediaSource::Item(item), None, None, cx);
        }
    }

    /// Opens a studio_take in the media panel: its parts (read on a thread the first time).
    fn open_studio_take(&mut self, item: Item, cx: &mut Context<Self>) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.studio_take_parts.entry(item.id) {
            e.insert(None);
            let (tx, it) = (self.tx.clone(), item.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Done::StudioTakeParts(it.id, media_of(&it)));
            });
        }
        self.opened_studio_take = Some(item);
        cx.notify();
    }

    /// Parts of a take (from the Library), at the end of the open project (a new one if none
    /// is open), each where it was in the studio_take's scene.
    pub fn add_parts(&mut self, parts: Vec<Part>, cx: &mut Context<Self>) {
        self.show(cx);
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        self.take_media(parts, Put::End, None, cx);
    }

    /// Takes what the threads send.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        let Some(mut bell) = self.bell.take() else { return };
        cx.spawn(async move |this, cx| {
            use futures_util::StreamExt;
            loop {
                // at once when something was told; else now and then, for what waits its turn
                let Ok(wait) = this.read_with(cx, |this, _| if this.in_view { 100 } else { 1000 }) else { break };
                {
                    let look = std::pin::pin!(crate::pace::every(wait, cx.background_executor()));
                    futures_util::future::select(look, bell.next()).await;
                }
                let alive = this.update(cx, |this, cx| {
                    this.tx.heard();
                    let busy = this.playing.is_some() || this.shuttle.is_some() || this.exporting.is_some() || this.busy;
                    this.strips_wait.store(busy, std::sync::atomic::Ordering::Relaxed);
                    // a frame or the meters: only the panels that show them (a Tick)
                    let (mut changed, mut ticked) = (false, false);
                    while let Ok(done) = this.rx.try_recv() {
                        if matches!(done, Done::Frame(..) | Done::Levels(..)) {
                            ticked = true;
                        } else if let Done::Rendering(m) = done {
                            // (a change only when the canvas's line comes or goes)
                            changed |= this.comp_rendering(m);
                            continue;
                        } else {
                            changed = true;
                        }
                        match done {
                            Done::Frame(t, image, placed) => {
                                this.busy = false;
                                if let Some((_, at)) = this.sought.take_if(|(want, _)| *want == t) {
                                    tracing::info!(ms = at.elapsed().as_millis() as u64, "Editor: the picture sought");
                                }
                                this.scopes.link.set_playing(this.playing.is_some());
                                if this.playing.is_none() {
                                    this.placed = placed;
                                }
                                if this.playing.is_some() {
                                    this.playhead = t;
                                }
                                if this.playing.is_some() {
                                    this.playback_shown(cx);
                                    this.shown += 1;
                                    this.shown_since.get_or_insert_with(std::time::Instant::now);
                                }
                                if let Some(image) = image {
                                    // the frame before last leaves the GPU's atlas (the last one
                                    // may still be on screen until the next draw)
                                    let last = this.preview.replace(image);
                                    if let Some(Picture::Image(gone)) = std::mem::replace(&mut this.retired, last) {
                                        cx.drop_image(gone, None);
                                    }
                                }
                            }
                            Done::Dropped => {
                                if this.playing.is_some() {
                                    this.playback_dropped(cx);
                                }
                            }
                            Done::Facts(id, f) => this.take_facts(id, f, cx),
                            Done::CollectProgress(p) => this.take_collect_progress(p, cx),
                            Done::Collected(r) => this.take_collected(*r, cx),
                            Done::Progress(p) => this.exporting = Some(p),
                            Done::ExportedOne(r) => this.exports_done.push(r),
                            Done::YouTube(e) => this.take_youtube(e, cx),
                            Done::Connect(e) => this.take_connect(e, cx),
                            Done::Voice(e) => this.take_voice(e, cx),
                            Done::Levels(tracks, master) => {
                                if this.playing.is_some() {
                                    // the mixer's meters read the meter bank (as Live's do)
                                    let bank = lightair_host::meters::meters();
                                    let store = |id: Id, (l, r): (f32, f32)| {
                                        let cell = bank.get(id).unwrap_or_else(|| bank.insert(id));
                                        let db = [mixer::peak_db(l), mixer::peak_db(r)];
                                        cell.store(&db, &db);
                                    };
                                    for (id, peak) in &tracks {
                                        store(*id, *peak);
                                    }
                                    store(crate::mixer::editor_master_id(), master);
                                    this.levels = tracks.into_iter().collect();
                                    this.master_level = master;
                                }
                            }
                            Done::Measured(rev, l) => {
                                this.measuring = false;
                                this.measured = Some(mixer::Measured { revision: rev, loudness: l });
                            }
                            Done::Exported(r) => {
                                this.exporting = None;
                                this.export_ended(r);
                                this.upload_after_export(cx);
                                this.studio.update(cx, |s, _| s.library_version += 1);
                            }
                            Done::Media(media, put, track) => this.take_media(media, put, track, cx),
                            Done::CompositionChanged(folder) => this.composition_changed(&folder, cx),
                            Done::Baked(media, r) => this.baked(media, r, cx),
                            Done::Comp(d) => this.take_comp(d, cx),
                            Done::BakeTick => this.bake_when_still(cx),
                            Done::Rendering(_) => {}
                            Done::Captions(r) => this.take_captions_timed(r, cx),
                            Done::Peaks(f, p) => {
                                this.peaks.insert(f, p);
                            }
                            Done::Cleaned(r) => this.take_cleaned(r, cx),
                            Done::Transcript(m, r) => this.take_transcript(m, r, cx),
                            Done::Frozen(c, t, r, hidden) => this.take_frozen(c, t, r, hidden, cx),
                            Done::Multicam(r, ids) => this.take_multicam(r, ids, cx),
                            Done::MulticamSound(r) => this.take_multicam_sound(r, cx),
                            Done::TrackPoint(p, f) => this.take_track_point(p, f, cx),
                            Done::Tracked(r) => this.take_tracked(r, cx),
                            Done::SceneProgress(c, f) => this.take_scene_progress(c, f, cx),
                            Done::Scenes(c, r) => this.take_scenes(c, r, cx),
                            Done::Stabilising(c, f) => this.take_stabilising(c, f, cx),
                            Done::Stabilised(c, r) => this.take_stabilised(c, r, cx),
                            Done::CameraStudying(c, f) => this.take_camera_studying(c, f, cx),
                            Done::FacesStudying(m, f) => this.take_faces_studying(m, f, cx),
                            Done::FacesStudied(m, r) => this.take_faces_studied(m, r, cx),
                            Done::BlurStudying(m, f) => this.take_blur_studying(m, f, cx),
                            Done::BlurStudied(m, r) => this.take_blur_studied(m, r, cx),
                            Done::CameraStudied(c, r) => this.take_camera_studied(c, r, cx),
                            Done::Reframing(c, f) => this.take_reframing(c, f, cx),
                            Done::Reframed(c, r) => this.take_reframed(c, r, cx),
                            Done::SpedUp(c, r) => this.take_sped_up(c, r, cx),
                            Done::Ducked(rev, c) => this.take_duck_curve(rev, c, cx),
                            Done::Reversed(c, r) => this.take_reversed(c, r, cx),
                            Done::StudioTakeParts(id, parts) => {
                                this.studio_take_parts.insert(id, Some(parts));
                            }
                            Done::ProxyProgress(f) => {
                                if let Some(p) = &mut this.proxying {
                                    p.1 = f;
                                }
                            }
                            Done::Proxied(file, r) => this.take_proxy(file, r, cx),
                            Done::Thumbs(r) => this.take_thumbs(r, cx),
                            Done::TextCards(p) => this.text_cards.made(p),
                            Done::Fonts(f) => this.take_fonts(f, cx),
                            Done::Swatches(keys) => this.take_swatches(keys, cx),
                            Done::Strip(f, s) => {
                                this.strips.insert(f, s);
                            }
                            Done::CompStrip(k, s) => {
                                this.comp_strips.insert(k, s);
                            }
                            Done::Ended => {
                                this.playback_note();
                                this.playing = None;
                                this.speaker = None;
                                this.shuttle = None;
                                // round again: from the in mark (or the start)
                                if this.looping {
                                    this.playhead = this.mark_in().unwrap_or(0);
                                    this.play_with(true, cx);
                                }
                            }
                            Done::SourceFrame(picture) => this.source_frame(picture),
                            Done::Rejected(files) => this.cant_read.rejected(files),
                            Done::Checked(path, r) => this.cant_read.checked(path, r),
                            Done::GuestsArrived(found, grown) => this.take_arrivals(found, grown, cx),
                            Done::Relinked(id, r) => this.take_relinked(id, r, cx),
                            Done::RelinkScan(n, f) => this.take_relink_scan(n, f, cx),
                            Done::RelinkedAll(r) => this.take_relinked_all(r, cx),
                            Done::Downloaded(r) => {
                                this.downloading = false;
                                looks::MODEL_THERE.forget();
                                this.note = Some(match r {
                                    Ok(()) => "The speech model is ready: make captions now.".into(),
                                    Err(e) => format!("The speech model couldn't be downloaded: {e}").into(),
                                });
                            }
                        }
                    }
                    this.pump();
                    // guests' files on their way (every 2 s while any is)
                    this.look_for_arrivals(cx);
                    // the frames-ready bars on composition clips, after a change (at most ten
                    // times a second while frames arrive; nothing at rest)
                    this.want_ready();
                    if ticked && this.playing.is_some() {
                        this.playback.seen += 1;
                    }
                    if changed {
                        cx.notify();
                    } else if ticked {
                        // (playing, the picture moves with every frame; the playhead, values, words and
                        // meters thirty times a second)
                        let all = this.playing.is_none() || this.told_all.elapsed() >= std::time::Duration::from_millis(28);
                        if all {
                            this.told_all = std::time::Instant::now();
                        }
                        cx.emit(if all { Tick::Play } else { Tick::Picture });
                    }
                    this.playing.is_some()
                });
                match alive {
                    Err(_) => break,
                    // (what threads tell in a rush, thumbnails or progress, is taken together; a
                    // playing picture never waits)
                    Ok(false) => cx.background_executor().timer(std::time::Duration::from_millis(12)).await,
                    Ok(true) => {}
                }
            }
        })
        .detach();
    }

    // ------------------------------------------------------------ projects

    pub fn open_project(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone() else { return };
        let Ok(mut p) = Project::load(&ws, id) else {
            self.note = Some("That project couldn't be read.".into());
            return;
        };
        self.stop(cx);
        self.undo.clear();
        self.redo.clear();
        // another project (or this one again, changed on disk): what's worked out per revision
        // is worked out again
        self.revision += 1;
        self.pick_only(None);
        self.playhead = 0;
        self.scroll_ms = 0.0;
        self.scroll_y = 0.0;
        self.preview = None;
        // a take's own zooms go onto the zoom track (saved with the next change)
        // the first canvas, unless the one shown is the project's
        if p.canvas(self.canvas).is_none() {
            self.canvas = p.canvases[0].id;
        }
        // (out of any scene or compound clip of the one open before)
        self.compound_trail.clear();
        self.scene_view.clear();
        if let Some(mut s) = p.seq_mut(self.canvas) {
            s.absorb_take_zooms();
        }
        {
            let mut pending = self.pending.lock().unwrap();
            pending.proxies = p.proxies;
            pending.scale = p.playback_quality().scale();
        }
        self.playback = Default::default();
        self.proxy_q.halted = false;
        // its compositions' folders watched: a file saved there is drawn at once
        for m in p.media.iter().filter(|m| m.kind == MediaKind::Composition) {
            compositions::watch(&m.path);
        }
        self.project = Some(p);
        self.start_renderer(0);
        self.make_proxies(cx);
        self.want_facts();
        self.want_duck_curve();
        // fonts its texts use that aren't on this computer yet
        self.want_project_fonts();
        if let Some(p) = &self.project {
            crate::quick::edited(p, true, cx);
        }
        cx.notify();
    }

    /// The texts drawn again from the start (fonts came after they were drawn with a fallback).
    pub(super) fn restart_renderer(&mut self, cx: &mut Context<Self>) {
        self.start_renderer(self.playhead);
        cx.notify();
    }

    /// A renderer made anew for the open sequence, its first frame the one at `at`.
    fn start_renderer(&mut self, at: u64) {
        let Some(seq) = self.owned() else { return };
        self.pending.lock().unwrap().seq = None;
        let (r, tx, pending) = (self.renderer.clone(), self.tx.clone(), self.pending.clone());
        self.busy = true;
        #[cfg(windows)]
        let visual = self.native.borrow_mut().as_mut().map_or(0usize, |n| n.player_visual() as usize);
        let scopes = self.scopes.link.clone();
        std::thread::spawn(move || {
            let mut guard = r.lock().unwrap();
            let preview = pending.lock().unwrap().preview;
            *guard = SequenceRenderer::new_with(seq.view(), preview).ok();
            if let Some(r) = guard.as_mut() {
                r.set_frame_source(compositions::player_source(tx.clone()));
            }
            let frame = guard.as_mut().map(|r| {
                // macOS: the player shows what the GPU drew, with no read back
                r.set_zero_copy(true);
                r.set_scope_link(Some(scopes));
                // the stage's viewing aids (a key's matte) show in the preview, never in an export
                r.set_show_views(true);
                // Windows: presented into the player's visual under the UI
                #[cfg(windows)]
                if visual != 0 {
                    r.set_visual(Some(visual as *mut std::ffi::c_void));
                }
                catch_up(r, &pending);
                let shown = r.shown(at);
                (Picture::of(shown, r.out_size()), r.placed().to_vec())
            });
            drop(guard);
            let (image, placed) = frame.unwrap_or_default();
            let _ = tx.send(Done::Frame(at, image, placed));
        });
    }

    /// A new project (1080p, 30 fps) called `name`, opened.
    pub fn new_project(&mut self, name: &str, cx: &mut Context<Self>) -> Option<Id> {
        let ws = self.workspace.clone().or_else(|| self.studio.read(cx).workspace_dir())?;
        self.workspace = Some(ws.clone());
        let name = if name.trim().is_empty() { "Untitled".to_string() } else { name.trim().to_string() };
        // as Settings › Editor has it: its canvas, frame rate, proxies and export preset
        let d = crate::prefs::load_from(&crate::prefs::path()).editor;
        let rate = lightair_render::timecode::Rate::of_fps(d.fps.clamp(1.0, 240.0));
        let mut p = Project::new(&name, d.size, rate.nominal());
        p.canvases[0].sequence.set_rate(rate, true);
        p.proxies = d.proxies;
        if let Some((_, _, preset)) = lightair_render::exporter::PRESETS.get(d.export_preset) {
            p.canvases[0].sequence.export = Some(*preset);
        }
        p.save(&ws).ok()?;
        let id = p.id;
        self.open_project(id, cx);
        Some(id)
    }

    fn start_naming(&mut self, rename: Option<Id>, window: &mut Window, cx: &mut Context<Self>) {
        let current = rename.and(self.project.as_ref().map(|p| p.name.clone())).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Project name"));
        input.update(cx, |s, cx| {
            s.set_value(current, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                this.naming = None;
                match rename {
                    Some(_) if this.read_only() => this.refuse_read_only(cx),
                    Some(_) => {
                        if let (Some(ws), Some(p)) = (this.workspace.clone(), this.project.as_mut())
                            && !name.is_empty()
                        {
                            p.name = name;
                            let _ = p.save(&ws);
                        }
                    }
                    None => {
                        this.new_project(&name, cx);
                    }
                }
                cx.notify();
            }
            InputEvent::Blur => {
                this.naming = None;
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        self.naming = Some((rename, input));
        cx.notify();
    }

    fn delete_project(&mut self, cx: &mut Context<Self>) {
        let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.take()) else { return };
        self.stop(cx);
        let _ = Project::delete(&ws, p.id);
        *self.renderer.lock().unwrap() = None;
        self.preview = None;
        self.note = Some(format!("Deleted “{}” (its media stay in the Library)", p.name).into());
        if let Some(next) = Project::list(&ws).first() {
            self.open_project(next.id, cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------ changes

    /// For the check driver: the inspector scrolled `y` points down.
    pub fn check_scroll(&mut self, y: f32, cx: &mut Context<Self>) {
        self.inspector_scroll.set_offset(point(px(0.), px(-y)));
        cx.notify();
    }

    /// For the check driver: the Effects panel showing one kind ("effects", "transitions",
    /// "frames").
    pub fn check_kind(&mut self, name: &str, cx: &mut Context<Self>) {
        self.left = match name {
            "frames" => LeftTab::Frames,
            _ => LeftTab::Frames,
        };
        cx.notify();
    }

    /// A change to the project as a whole (its media, its canvases): saved, undoable.
    fn change_project(&mut self, f: impl FnOnce(&mut Project), cx: &mut Context<Self>) {
        // (a newer Lightair's project: read-only)
        if self.read_only() {
            self.refuse_read_only(cx);
            return;
        }
        if self.model.apply_project(f) {
            self.settle(cx);
        }
    }

    /// A change to the canvas shown: saved, undoable, drawn again.
    fn change(&mut self, f: impl FnOnce(&mut SeqMut), cx: &mut Context<Self>) {
        if self.read_only() {
            self.refuse_read_only(cx);
            return;
        }
        // (a field being dragged is one undo step, when it ends)
        if self.model.apply(f) {
            self.settle(cx);
        }
    }

    /// A change made: the model saves it; the player, the background work and the panels
    /// catch up.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.workspace.is_none() || self.project.is_none() {
            return;
        }
        self.model.commit();
        self.maybe_backup();
        self.refresh(cx);
    }

    /// The window's side brought up to date with the model (after a change, an undo, or an edit
    /// the model made itself).
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(proxies) = self.project.as_ref().map(|p| p.proxies) else { return };
        if let Some(p) = &self.project {
            crate::quick::edited(p, false, cx);
        }
        {
            let mut pending = self.pending.lock().unwrap();
            pending.seq = self.owned_shown();
            pending.proxies = proxies;
        }
        self.seq_stale = false;
        self.request(self.playhead);
        self.clean_voices(cx);
        self.make_proxies(cx);
        self.want_duck_curve();
        self.want_camera_studies(cx);
        self.want_face_studies(cx);
        self.want_blur_studies(cx);
        cx.notify();
    }

    pub fn undo(&mut self, back: bool, cx: &mut Context<Self>) {
        // files the step changes (a composition's page): their compositions drawn anew
        let files: Vec<PathBuf> = if back { self.undo.last() } else { self.redo.last() }
            .map(|v| v.files.iter().map(|f| f.path.clone()).collect())
            .unwrap_or_default();
        let Some(name) = self.model.step_back(back) else { return };
        if !files.is_empty() {
            self.files_restored(&files, cx);
        }
        // named, as Live's undo is ("Undo: Split “Intro”")
        self.studio.update(cx, |s, _| s.issue = Some(format!("{}: {name}", if back { "Undo" } else { "Redo" }).into()));
        self.settle(cx);
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        // a picked transition, or a clip's picked keys, before any clip
        if self.delete_picked_transition(cx) || self.delete_picked_keys(cx) {
            return;
        }
        if self.delete_screen_zoom(cx) || self.delete_zoom(cx) || self.delete_layout(cx) || self.hide_keys_selection(true, cx) {
            return;
        }
        if self.picked_with_links().is_empty() && self.hide_picked_pointer(cx) {
            return;
        }
        // with linkage, what's linked to it goes too
        let picked = self.picked_with_links();
        if picked.is_empty() {
            return;
        }
        self.pick_only(None);
        self.change(
            |s| {
                for c in picked {
                    s.remove(c);
                }
                s.tidy();
            },
            cx,
        );
    }

    fn split(&mut self, cx: &mut Context<Self>) {
        if self.read_only() {
            self.refuse_read_only(cx);
            return;
        }
        let revision = self.revision;
        self.model.split_here();
        if self.revision != revision {
            self.refresh(cx);
        }
    }

    /// Adds a Library item or imported medium at `at` (on `track` if given), or the main track's end.
    fn add(&mut self, source: MediaSource, at: Option<u64>, track: Option<usize>, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        match source {
            MediaSource::Media(id) => self.change(
                |s| {
                    let c = match at {
                        Some(t) => s.place(id, t, track),
                        None => s.append(id),
                    };
                    // a video's sound on an audio track of its own, linked (as Premiere has it)
                    if let Some(c) = c {
                        s.detach_sounds(c);
                    }
                },
                cx,
            ),
            MediaSource::Part(part) => self.take_media(vec![*part], Put::at(at), track, cx),
            MediaSource::Block(key) => self.add_block(&key, at, track, cx),
            MediaSource::Content(content, place) => {
                let at = at.unwrap_or(self.playhead);
                let mut made = None;
                self.change(
                    |s| {
                        let id = s.place_content_on(content, at, 3_000, track);
                        if let Some(c) = s.clip_mut(id) {
                            c.transform = place;
                        }
                        made = Some(id);
                    },
                    cx,
                );
                self.pick_only(made);
                self.tab = InspectorTab::Text;
                cx.notify();
            }
            MediaSource::Item(item) => {
                // reading the files takes a moment: off the window's thread
                let tx = self.tx.clone();
                self.note = Some(format!("Adding “{}”…", item.title).into());
                std::thread::spawn(move || {
                    let _ = tx.send(Done::Media(media_of(&item), Put::at(at), track));
                });
                cx.notify();
            }
        }
    }

    fn take_media(&mut self, parts: Vec<Part>, put: Put, track: Option<usize>, cx: &mut Context<Self>) {
        if parts.is_empty() {
            self.note = Some("Its files couldn't be read (moved? Locate them in the Library).".into());
            return;
        }
        // a raw recording's widgets that are pictures, or can't be drawn again: why
        let mut whys = parts
            .iter()
            .find_map(|p| p.media.as_ref()?.take_folder())
            .filter(|_| parts.len() > 1)
            .map(|f| lightair_render::raw_layout::widget_notes(&f))
            .unwrap_or_default()
            .into_iter();
        self.note = whys.next().map(|first| match whys.len() {
            0 => first.into(),
            n => format!("{first} (And {n} more.)").into(),
        });
        let ws = self.workspace.clone();
        let at = match put {
            Put::At(t) => Some(t),
            Put::End | Put::Keep => None,
        };
        // a studio_take's look lives in the workspace (the screen recording look), made from how
        // it looked live the first time
        let looks = ws.as_ref().map(|ws| ws.join("recordings").join("edits"));
        if let Some(dir) = &looks {
            let workspace = self.studio.read(cx).workspace();
            for m in parts.iter().filter_map(|p| p.media.as_ref()) {
                // (one that kept how its screens looked needs none)
                if let (Some(folder), Some(item)) = (&m.studio_take, m.item)
                    && m.screen.as_ref().is_none_or(|s| !s.recorded)
                {
                    crate::studio::seed_take_look(dir, item, folder, m.duration_ms, workspace);
                }
            }
        }
        // (a raw recording goes in as it went on air: the magnet doesn't close its gaps)
        let timed = parts.iter().any(|p| !p.spans.is_empty());
        // (on a canvas nothing was done on yet: the show's own size and rate, not the default)
        let show = (timed && !matches!(put, Put::Keep)).then(|| self.show_of(&parts)).flatten();
        let place = |s: &mut SeqMut| match put {
            // the media kept, nothing placed
            Put::Keep => {
                for mut part in parts {
                    if let Some(mut m) = part.media.take() {
                        if let (Some(dir), Some(item)) = (&looks, m.item.filter(|_| m.fills_frame())) {
                            m.look = Some(dir.join(format!("{item}.json")));
                        }
                        s.add_media(m);
                    }
                }
            }
            // the parts placed together, sounds apart, linked (lightair-render's add_parts)
            _ => {
                if let Some((size, fps)) = show {
                    s.size = size;
                    s.set_rate(lightair_render::timecode::Rate::of_fps(fps), true);
                }
                // (a quick recording on a canvas of its own: with its finished look)
                let dress = show.and_then(|_| crate::quick::dress_of(&parts.iter().find_map(|p| p.media.as_ref()?.take_folder())?));
                s.add_parts(parts, at, track, looks.as_deref());
                if let Some(dress) = dress {
                    dress.put_on(s);
                }
            }
        };
        if timed {
            self.change_keeping_gaps(place, cx);
        } else {
            self.change(place, cx);
        }
    }

    /// The size and rate the show a raw recording's `parts` are from had, when they go into a project
    /// nothing was done in yet (only made, by adding them say).
    fn show_of(&self, parts: &[Part]) -> Option<((u32, u32), f64)> {
        let p = self.project.as_ref()?;
        let bare = |s: &Sequence| s.markers.is_empty() && s.tracks.iter().all(|t| t.clips.is_empty());
        if self.undo.len() > 0 || p.canvases.len() != 1 || !p.media.is_empty() || !bare(&p.canvases[0].sequence) {
            return None;
        }
        let folder = parts.iter().find_map(|p| p.media.as_ref()?.take_folder())?;
        take_player::show_size(&folder)
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Import".into()) });
        let tx = self.tx.clone();
        cx.spawn_in(window, async move |_, _| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            std::thread::spawn(move || Self::read_files(paths, Put::Keep, tx));
        })
        .detach();
    }

    /// Files added to the open project (a new one if none is open), at the main track's end.
    pub fn add_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.show(cx);
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || Self::read_files(paths, Put::End, tx));
    }

    // ------------------------------------------------------------ the player

    /// Frames at the size the player shows them (the smallest preview size that covers it).
    fn fit_preview(&mut self) {
        let (w, h) = self.player_px.get();
        if w < 2.0 {
            return;
        }
        // larger than them all: the sequence's own size (a box it fits in)
        let fits = PREVIEW_BOXES.iter().copied().find(|b| b.0 as f32 >= w && b.1 as f32 >= h).or(Some((7680, 4320)));
        if fits != self.preview_box {
            self.preview_box = fits;
            self.pending.lock().unwrap().preview = fits;
            if self.playing.is_none() {
                self.request(self.playhead);
            }
        }
    }

    fn request(&mut self, t: u64) {
        self.wanted = Some(t);
        self.pump();
    }

    fn pump(&mut self) {
        if self.busy || self.playing.is_some() {
            return;
        }
        let Some(t) = self.wanted.take() else { return };
        // a drag's changes: the sequence as it is now, for the renderer
        if std::mem::take(&mut self.seq_stale) {
            self.pending.lock().unwrap().seq = self.owned_shown();
        }
        let (r, tx, pending) = (self.renderer.clone(), self.tx.clone(), self.pending.clone());
        self.busy = true;
        std::thread::spawn(move || {
            let mut guard = r.lock().unwrap();
            let frame = guard.as_mut().map(|r| {
                catch_up(r, &pending);
                let shown = r.shown(t);
                (Picture::of(shown, r.out_size()), r.placed().to_vec())
            });
            let (image, placed) = frame.unwrap_or_default();
            let _ = tx.send(Done::Frame(t, image, placed));
        });
    }

    pub fn play(&mut self, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            // playing while a voice-over records: it stops
            self.voice_over(cx);
            return;
        }
        if self.playing.is_some() || self.shuttle.is_some() {
            self.halt(cx);
            return;
        }
        self.playback.reset();
        self.play_with(true, cx);
    }

    /// Plays from the playhead, with its sound or without.
    fn play_with(&mut self, sound: bool, cx: &mut Context<Self>) {
        let end = self.seq().map_or(0, |s| s.duration_ms());
        if self.playhead + 100 >= end {
            self.playhead = 0;
        }
        if std::mem::take(&mut self.seq_stale) {
            self.pending.lock().unwrap().seq = self.owned_shown();
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r, tx, from, flag, pending) = (self.renderer.clone(), self.tx.clone(), self.playhead, stop.clone(), self.pending.clone());
        self.playing = Some(stop);
        self.speaker = if sound { self.heard(|s| speaker::Speaker::start(s, from)) } else { None };
        let clock = self.speaker.as_ref().map(|s| s.clock());
        // the meters, from a level-only mix beside the sound
        if let Some(c) = &clock {
            self.meter_while_playing(from, flag.clone(), c.clone());
        }
        let step = (1000.0 / self.seq().map_or(30.0, |s| s.fps.max(1.0))).round() as u64;
        (self.playback.from, self.playback.seen) = (from, 0);
        // frames are made ahead on one thread and shown in time on another
        let (made, ready) = std::sync::mpsc::sync_channel::<(u64, Option<Picture>)>(4);
        let render_flag = flag.clone();
        let paced_clock = clock.clone();
        let paced_tx = tx.clone();
        std::thread::spawn(move || {
            let mut guard = r.lock().unwrap();
            let Some(r) = guard.as_mut() else { return };
            catch_up(r, &pending);
            let size = r.out_size();
            // Windows: frames presented as they're made go to the screen then, so each is made
            // when it's due (made ahead, they'd show early, ahead of the sound)
            if r.presents() {
                drop(made);
                let stopped = || render_flag.load(std::sync::atomic::Ordering::Relaxed);
                if let Some(c) = &paced_clock {
                    c.start();
                }
                let start = std::time::Instant::now();
                let now = || match paced_clock.as_ref().and_then(|c| c.heard_ms()) {
                    Some(ms) => ms,
                    None if paced_clock.is_some() && start.elapsed() < std::time::Duration::from_secs(1) => 0,
                    None => start.elapsed().as_millis() as u64,
                };
                r.play_paced(
                    from,
                    |t| {
                        let due = t.saturating_sub(from);
                        loop {
                            let n = now();
                            if stopped() {
                                return None;
                            }
                            if n >= due {
                                // more than two frames late: skipped
                                if n > due + 2 * step {
                                    let _ = paced_tx.send(Done::Dropped);
                                }
                                return Some(n <= due + 2 * step);
                            }
                            std::thread::sleep(std::time::Duration::from_millis((due - n).min(10)));
                        }
                    },
                    |t, shown| !stopped() && paced_tx.send(Done::Frame(t, Picture::of(shown, size), Vec::new())).is_ok(),
                );
                if !stopped() {
                    let _ = paced_tx.send(Done::Ended);
                }
                return;
            }
            r.play_shown(from, |t, shown| made.send((t, Picture::of(shown, size))).is_ok() && !render_flag.load(std::sync::atomic::Ordering::Relaxed));
        });
        std::thread::spawn(move || {
            let stopped = || flag.load(std::sync::atomic::Ordering::Relaxed);
            // the clock (and the sound) start with the first frame
            let Ok(first) = ready.recv() else { return };
            if let Some(c) = &clock {
                c.start();
            }
            let start = std::time::Instant::now();
            // in time with the sound when there is some, else the clock
            let now = || match clock.as_ref().and_then(|c| c.heard_ms()) {
                Some(ms) => ms,
                // the sound starting: a moment's wait for it
                None if clock.is_some() && start.elapsed() < std::time::Duration::from_secs(1) => 0,
                None => start.elapsed().as_millis() as u64,
            };
            let mut shown = std::time::Instant::now();
            for (t, image) in std::iter::once(first).chain(ready.iter()) {
                let due = t.saturating_sub(from);
                loop {
                    let n = now();
                    if n >= due || stopped() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis((due - n).min(10)));
                }
                if stopped() {
                    return;
                }
                // more than two frames late: skipped (unless nothing has been shown lately)
                if now() > due + 2 * step && shown.elapsed() < std::time::Duration::from_millis(100) {
                    let _ = tx.send(Done::Dropped);
                    continue;
                }
                shown = std::time::Instant::now();
                let _ = tx.send(Done::Frame(t, image, Vec::new()));
            }
            if !stopped() {
                let _ = tx.send(Done::Ended);
            }
        });
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.playback_note();
        if let Some(s) = self.playing.take() {
            s.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if self.shuttle.take().is_some() {
            self.shuttle_gen += 1;
        }
        self.speaker = None;
        self.busy = false;
        self.levels.clear();
        self.master_level = (0.0, 0.0);
        cx.notify();
    }

    fn seek(&mut self, t: u64, cx: &mut Context<Self>) {
        self.stop(cx);
        self.playhead = t;
        if crate::ui::motion::counting() {
            self.sought = Some((t, std::time::Instant::now()));
        }
        self.request(t);
        cx.notify();
    }

    // ------------------------------------------------------------ the timeline's maths

    fn pps(&self) -> f32 {
        PPS * self.zoom
    }

    /// A window x as a time on the timeline: the nearest frame's start.
    fn time_at(&self, x: Pixels) -> Option<u64> {
        let b = (*self.timeline_bounds.borrow())?;
        let px = f32::from(x - b.origin.x) - HEADER_W;
        Some(self.on_frame(((px / self.pps() * 1000.0) + self.scroll_ms).max(0.0) as u64))
    }

    fn x_of(&self, ms: u64) -> f32 {
        (ms as f32 - self.scroll_ms) / 1000.0 * self.pps()
    }

    /// A track's height as drawn: its own, times the track-height slider, and its opened
    /// composition clips' inner lanes (editor/lanes).
    fn row_h(&self, t: &lightair_render::sequence::Track) -> f32 {
        self.base_row_h(t) + self.lanes_extra(t)
    }

    /// A track's own height as drawn (its clips' height), without inner lanes.
    fn base_row_h(&self, t: &lightair_render::sequence::Track) -> f32 {
        (track_h(t) * self.rows_zoom).max(ROW_MIN).round()
    }

    /// How far down the tracks are scrolled (px), within what there is to show.
    fn scroll_y(&self) -> f32 {
        self.scroll_y.clamp(0.0, self.max_scroll_y())
    }

    /// How far down the tracks can scroll: to the empty room under the last one.
    fn max_scroll_y(&self) -> f32 {
        let Some(b) = *self.timeline_bounds.borrow() else { return 0.0 };
        let rows: f32 = self.seq().map_or(0.0, |s| s.tracks.iter().map(|t| self.row_h(t)).sum::<f32>()) + self.scene_sound_h() + SPARE_H;
        let room = f32::from(b.size.height) - self.tracks_top();
        (rows - room).max(0.0)
    }

    /// How far the timeline can scroll along time (px): to half a view past the end.
    /// How far to the right anything on the timeline is drawn (points from its left end): its width as
    /// last laid out and a little more, so a window being widened isn't a frame behind.
    fn shown_w(&self) -> f32 {
        // (asked for each clip: nothing here may look through them all)
        self.timeline_bounds.borrow().map_or(4000.0, |b| (f32::from(b.size.width) - HEADER_W + 200.0).clamp(400.0, 4000.0))
    }

    fn max_scroll_x(&self) -> f32 {
        let Some((l, _, r, _)) = self.lanes_rect() else { return 0.0 };
        let shown = (r - l) / self.pps() * 1000.0;
        let end = self.seq().map_or(0, |s| s.duration_ms()) as f32 + shown * 0.5;
        ((end - shown).max(0.0) / 1000.0 * self.pps()).max(0.0)
    }

    /// Where the first track's top is, from the timeline's top (scrolled).
    fn rows_top(&self) -> f32 {
        self.tracks_top() - self.scroll_y()
    }

    /// Zooms the timeline by `k`, keeping the moment under window x `at` where it is.
    fn zoom_timeline(&mut self, k: f32, at: Pixels) {
        let x = self.timeline_bounds.borrow().map_or(0.0, |b| (f32::from(at - b.origin.x) - HEADER_W).max(0.0));
        let t = self.scroll_ms + x / self.pps() * 1000.0;
        self.zoom = (self.zoom * k).clamp(0.05, 40.0);
        self.scroll_ms = (t - x / self.pps() * 1000.0).max(0.0);
    }

    /// The track under a window y.
    fn track_at(&self, y: Pixels) -> Option<usize> {
        let b = (*self.timeline_bounds.borrow())?;
        let seq = self.seq()?;
        let mut top = f32::from(b.origin.y) + self.rows_top();
        let y = f32::from(y);
        for (i, t) in seq.tracks.iter().enumerate() {
            let h = self.row_h(t);
            if y >= top && y < top + h {
                return Some(i);
            }
            top += h;
        }
        None
    }

    /// `t`, pulled to a snap point (what the Snap to menu allows: clip edges, markers, in and out,
    /// the playhead) within 8 pixels, else to the nearest frame's start. What it snapped to is
    /// kept for the guide line drawn while dragging.
    fn snap(&self, t: i64, except: Option<Id>) -> u64 {
        let frame = self.on_frame(t.max(0) as u64);
        let Some(seq) = self.seq().filter(|_| self.snapping && !self.snap_off) else { return frame };
        let points = seq.snap_targets(except, seq.snap_to, self.playhead);
        let reach = 8.0 / self.pps() * 1000.0;
        let hit = points
            .into_iter()
            .map(|p| ((p.at as i64 - t).abs(), p))
            .filter(|(d, _)| (*d as f32) < reach)
            .min_by_key(|(d, _)| *d)
            .map(|(_, p)| p);
        match hit {
            Some(p) => {
                use lightair_render::sequence::SnapKind;
                let what = match &p.kind {
                    SnapKind::ClipEdge => "Clip edge".to_string(),
                    SnapKind::In => "In".to_string(),
                    SnapKind::Out => "Out".to_string(),
                    SnapKind::Playhead => "Playhead".to_string(),
                    SnapKind::Marker(n) => format!("{} · {}", if n.is_empty() { "Marker" } else { n }, tenths(p.at)),
                };
                *self.snap_hit.borrow_mut() = Some((p.at, what));
                p.at
            }
            None => frame,
        }
    }

    fn begin_drag(&mut self, d: Drag) {
        self.drag_before = self.version();
        self.drag_packed = self.main_packed();
        self.drag = Some(d);
    }

    fn drag_to(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        self.last_drag_x = Some(f32::from(pos.x));
        *self.snap_hit.borrow_mut() = None;
        let Some(t) = self.time_at(pos.x) else { return };
        match drag {
            Drag::Scrub => {
                self.playhead = t.min(self.seq().map_or(0, |s| s.duration_ms()));
                self.request(self.playhead);
                self.scrub_sound(self.playhead, cx);
                cx.emit(Tick::Play);
                return;
            }
            Drag::Move { clip, grab_ms } => {
                let len = self.seq().and_then(|s| s.clip(clip)).map_or(0, |c| c.len_ms());
                let start = self.snap(t as i64 - grab_ms, Some(clip));
                // or its end snaps
                let by_end = self.snap(start as i64 + len as i64, Some(clip));
                let start = if by_end != start + len { by_end.saturating_sub(len) } else { start };
                let track = self.track_at(pos.y);
                // several picked: they all move by as much (in time)
                if self.move_picked(clip, start) {
                    cx.notify();
                    return;
                }
                if let Some(seq) = self.sequence_mut() {
                    let (cur, _) = seq.find(clip).unwrap_or((0, 0));
                    let kind = seq.tracks[cur].kind;
                    let to = track.filter(|t| seq.tracks.get(*t).is_some_and(|tr| tr.kind == kind)).unwrap_or(cur);
                    if !seq.move_clip(clip, to, start) {
                        seq.move_clip(clip, cur, start);
                    }
                }
            }
            Drag::TransitionEdge { clip, right, x, from } => {
                self.drag_transition_edge(clip, right, x, from, f32::from(pos.x));
            }
            Drag::Volume { clip, y, from } => {
                let playhead = self.playhead;
                // the line follows the pointer: half the part under the header is a doubling
                let body = self
                    .seq()
                    .and_then(|s| s.find(clip).map(|(t, _)| self.base_row_h(&s.tracks[t])))
                    .unwrap_or(AUDIO_H)
                    - 10.0
                    - CLIP_HEAD;
                let v = (from + (y - f32::from(pos.y)) / (body.max(8.0) / 2.0)).clamp(0.0, 2.0);
                let v = (v * 20.0).round() / 20.0;
                if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
                    // with volume keys, all of them move together
                    let d = v - c.volume_at(playhead.clamp(c.start_ms, c.end_ms().saturating_sub(1)));
                    if c.volume_keys.is_empty() {
                        c.volume = v;
                    } else {
                        c.volume_keys.iter_mut().for_each(|k| k.volume = (k.volume + d).clamp(0.0, 4.0));
                    }
                    self.note = Some(format!("Volume {:.0}%", v * 100.0).into());
                }
                self.after_drag_change();
            }
            Drag::PickedKeys { clip, x } => {
                let delta = ((f32::from(pos.x) - x) / self.pps() * 1000.0).round() as i64;
                self.drag_picked_keys(clip, delta);
            }
            Drag::VolumeKey { clip, index, x, y, at, from, half } => {
                let v = (from + (y - f32::from(pos.y)) / half.max(4.0)).clamp(0.0, 2.0);
                let v = (v * 100.0).round() / 100.0;
                let moved = (at as i64 + ((f32::from(pos.x) - x) / self.pps() * 1000.0).round() as i64).max(0) as u64;
                if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
                    // along, between its neighbours
                    let lo = if index == 0 { 0 } else { c.volume_keys[index - 1].at_ms + 1 };
                    let hi = c.volume_keys.get(index + 1).map_or(c.len_ms(), |k| k.at_ms.saturating_sub(1));
                    if let Some(k) = c.volume_keys.get_mut(index) {
                        k.volume = v;
                        k.at_ms = moved.clamp(lo, hi.max(lo));
                    }
                    self.note = Some(format!("Volume {:.0}%", v * 100.0).into());
                }
                self.after_drag_change();
            }
            Drag::Bend { clip, index, y, from, rising } => {
                let up = (y - f32::from(pos.y)) / 40.0;
                let b = (from + if rising { -up } else { up }).clamp(-1.0, 1.0);
                if let Some(k) = self.sequence_mut().and_then(|s| s.clip_mut(clip)).and_then(|c| c.volume_keys.get_mut(index)) {
                    k.bend = (b * 100.0).round() / 100.0;
                }
                self.after_drag_change();
            }
            Drag::Zoom { index, clip, part, .. } if clip != Id::nil() => self.drag_screen_zoom(clip, index, part, t),
            Drag::Zoom { media, index, clip, part } => self.drag_zoom(media, index, clip, part, t),
            Drag::Layout { index, part } => self.drag_layout(index, part, t),
            Drag::PointerSel { from } => self.drag_pointer_sel(from, t),
            Drag::Keys { anchor } => {
                self.drag_keys(anchor, t);
                cx.notify();
                return;
            }
            Drag::TrackMove { .. } => {
                self.track_move_to(pos, cx);
                return;
            }
            Drag::TrackHeight { track, y, from } => {
                // (dragged as drawn; kept at the height it is with the slider at its middle)
                let h = ((from + f32::from(pos.y) - y) / self.rows_zoom).clamp(26.0, 220.0).round();
                if let Some(t) = self.sequence_mut().and_then(|s| s.tracks.get_mut(track)) {
                    t.height = Some(h);
                }
            }
            Drag::Ripple { .. } | Drag::Roll { .. } | Drag::Slip { .. } | Drag::Slide { .. } => {
                // from the timeline as it was when the drag began
                let before = self.drag_before.as_ref().and_then(|v| v.canvases.iter().chain(v.compounds.iter()).find(|c| c.id == v.canvas)).map(|c| c.sequence.clone());
                let Some(before) = before else { return };
                let alone = self.drag_alone;
                let snapped = |this: &Self, except: Id| this.snap(t as i64, Some(except));
                let Some(lens) = self.project.as_ref().map(trim::Lengths::of) else { return };
                let len = |c: &lightair_render::sequence::Clip| lens.of_clip(c);
                let target = match drag {
                    Drag::Ripple { clip, .. } | Drag::Roll { left: clip } => Some(snapped(self, clip)),
                    _ => None,
                };
                if let Some(seq) = self.sequence_mut() {
                    match drag {
                        Drag::Ripple { clip, start } => trim::ripple(seq, &before, clip, start, target.unwrap_or(t), len, alone),
                        Drag::Roll { left } => trim::roll(seq, &before, left, target.unwrap_or(t), len, alone),
                        Drag::Slip { clip, grab_ms } => trim::slip(seq, &before, clip, grab_ms - t as i64, len, alone),
                        Drag::Slide { clip, grab_ms } => trim::slide(seq, &before, clip, t as i64 - grab_ms, len, alone),
                        _ => {}
                    }
                    // (after: each starts again from the timeline as it was)
                    if let Drag::Ripple { clip, .. } | Drag::Roll { left: clip } | Drag::Slip { clip, .. } | Drag::Slide { clip, .. } = drag {
                        seq.act_on_cover(clip);
                    }
                }
                self.after_drag_change();
            }
            Drag::TrimStart(clip) | Drag::TrimEnd(clip) => {
                let start = matches!(drag, Drag::TrimStart(_));
                let t = self.snap(t as i64, Some(clip));
                let (linkage, alone) = (self.linkage, self.drag_alone);
                if let Some(mut seq) = self.seq_mut() {
                    // linked clips with the same edge (a video and its sound) trim with it
                    let edge = |c: &lightair_render::sequence::Clip| if start { c.start_ms } else { c.end_ms() };
                    let mine = seq.clip(clip).map(edge);
                    let mut all = vec![clip];
                    if linkage && !alone {
                        all.extend(seq.linked(clip).into_iter().filter(|c| *c != clip && seq.clip(*c).map(edge).zip(mine).is_some_and(|(a, b)| a.abs_diff(b) <= 2)));
                    }
                    for c in all {
                        if start {
                            seq.trim_start(c, t);
                        } else {
                            seq.trim_end(c, t);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    /// A moment of sound at `t` while scrubbing (a new one at most every 90 ms, each heard for
    /// 140 ms).
    fn scrub_sound(&mut self, t: u64, cx: &mut Context<Self>) {
        if !self.scrub_audio || self.playing.is_some() {
            return;
        }
        // only when the playhead reached another frame (holding still is silent), and not
        // more often than a snippet lasts
        let frame = (1000.0 / self.seq().map_or(30.0, |s| s.fps.max(1.0))).round() as u64;
        if self.scrub_at.is_some_and(|a| a.abs_diff(t) < frame) || self.scrub.as_ref().is_some_and(|(_, at)| at.elapsed() < std::time::Duration::from_millis(80)) {
            return;
        }
        self.scrub_at = Some(t);
        let Some(sp) = self.heard(|s| speaker::Speaker::snippet(s, t, 110)) else { return };
        sp.clock().start();
        let began = std::time::Instant::now();
        self.scrub = Some((sp, began));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let _ = this.update(cx, |this, _| {
                if this.scrub.as_ref().is_some_and(|(_, at)| *at == began) {
                    this.scrub = None;
                }
            });
        })
        .detach();
    }

    /// The top of track `ti` (a window y).
    fn track_top(&self, ti: usize) -> Option<f32> {
        let b = (*self.timeline_bounds.borrow())?;
        let seq = self.seq()?;
        let above: f32 = seq.tracks.iter().take(ti).map(|t| self.row_h(t)).sum();
        Some(f32::from(b.origin.y) + self.rows_top() + above)
    }

    /// The renderer takes a change made by dragging (one undo step when the drag ends).
    fn after_drag_change(&mut self) {
        // (copied for the renderer as its next frame is made, not on every move)
        self.seq_stale = true;
        self.request(self.playhead);
    }

    /// A drag ended: what it changed is one undo step.
    fn drag_end(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        *self.snap_hit.borrow_mut() = None;
        self.snap_off = false;
        if matches!(drag, Drag::Scrub) {
            self.scrub_at = None;
            return;
        }
        if let Drag::TrackMove { from, .. } = drag {
            self.drag = Some(drag);
            self.end_track_move(from, cx);
            return;
        }
        if matches!(drag, Drag::Keys { .. }) {
            self.drag_before = None;
            return;
        }
        if let Drag::PickedKeys { clip, x } = drag {
            let delta = self.last_drag_x.map_or(0, |lx| ((lx - x) / self.pps() * 1000.0).round() as i64);
            self.end_key_drag(clip, delta);
        }
        if let Some(before) = self.drag_before.take() {
            // (a ripple keeps its gaps: it moves the clips after it itself)
            if !matches!(drag, Drag::Ripple { .. }) {
                let packed = std::mem::take(&mut self.drag_packed);
                self.keep_magnet(packed);
            }
            if let Some(s) = self.sequence_mut() {
                s.tidy();
            }
            self.keep_covered(&before);
            if self.version().as_ref() != Some(&before) {
                self.undo.push(before);
                self.redo.clear();
            } else if let Drag::Move { clip, .. } = drag {
                // a click (nothing moved): it, with what's linked to it when linkage is on
                self.picked = if self.linkage && !self.drag_alone {
                    self.seq().map(|s| s.linked(clip)).unwrap_or_else(|| vec![clip])
                } else {
                    vec![clip]
                };
                self.selected = Some(clip);
            }
        }
        self.settle(cx);
    }

    /// A studio_take's look, changed: in the project, where a take's screen keeps it (one undo step);
    /// for one from before, saved where the media says and drawn again.
    fn change_look(&mut self, media: Id, f: impl FnOnce(&mut Edit), cx: &mut Context<Self>) {
        let Some(m) = self.medium(media).cloned() else { return };
        if m.screen.is_some() {
            self.change_project(
                |p| {
                    if let Some(m) = p.media.iter_mut().find(|m| m.id == media) {
                        m.change_take_edit(f);
                    }
                },
                cx,
            );
            return;
        }
        let Some(path) = m.look.clone().or_else(|| m.studio_take.as_ref().map(|t| t.join("edit.json"))) else { return };
        let mut e = Edit::load(&path).unwrap_or_else(|_| {
            let mut e = Edit::new(m.duration_ms.max(1));
            if let Some(log) = m.studio_take.as_ref().and_then(|t| lightair_store::input_log::Log::read(&t.join("input.bin")).ok()) {
                e.zooms = zoom::auto(&log, m.duration_ms);
            }
            e
        });
        f(&mut e);
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = e.save(&path);
        self.looks_read.borrow_mut().1.insert(path, e);
        // playback holds the renderer: stopped first
        self.stop(cx);
        if let Some(r) = self.renderer.lock().unwrap().as_mut() {
            r.forget_studio_take(media);
        }
        self.request(self.playhead);
        cx.notify();
    }

    /// A studio_take's look: read from its file once per change to the project (and kept as
    /// `change_look` saves it), not on every draw.
    fn look_of(&self, media: &Media) -> Edit {
        if media.screen.is_some() {
            return media.take_edit();
        }
        let Some(path) = media.look.clone().or_else(|| media.studio_take.as_ref().map(|t| t.join("edit.json"))) else {
            return Edit::new(media.duration_ms.max(1));
        };
        let mut read = self.looks_read.borrow_mut();
        if read.0 != self.revision {
            *read = (self.revision, Default::default());
        }
        read.1
            .entry(path)
            .or_insert_with_key(|p| Edit::load(p).unwrap_or_else(|_| Edit::new(media.duration_ms.max(1))))
            .clone()
    }

    // ------------------------------------------------------------ view

    fn chips<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        options: &[(&'static str, T)],
        current: T,
        on: impl Fn(&mut Self, T, &mut Context<Self>) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        self.segmented(SharedString::from(id), options, current, on, cx)
    }

    /// A labelled number field: `value` shown with `unit`, `step` a point of drag, `apply` the
    /// value typed or dragged to.
    #[allow(clippy::too_many_arguments)]
    fn stepper(
        &self,
        id: &'static str,
        label: &'static str,
        value: f32,
        unit: &'static str,
        step: f32,
        snap: f32,
        apply: impl Fn(&mut Self, f32, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = if snap >= 1.0 { format!("{value:.0}{unit}") } else { format!("{value:.2}{unit}") };
        self.number(SharedString::from(id), label, value, text, step, snap, None, std::rc::Rc::new(apply), cx)
    }

    /// For the window's title bar, beside the workspace: the project picker (and its name
    /// being typed).
    pub fn title_left(&self, cx: &mut Context<Self>) -> AnyElement {
        let (picker, _) = self.title_parts(cx);
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(ui::icon("chevron-right").size(px(12.)).text_color(tok::text_tertiary()))
            .child(div().p_0p5().rounded(px(8.)).bg(tok::bg_panel()).border_1().border_color(tok::border()).child(picker))
            .when_some(self.naming.as_ref(), |d, (_, input)| d.child(div().w(px(200.)).child(TextInput::new(input).small())))
            .children(self.template_naming_field())
            .into_any_element()
    }

    /// For the window's title bar, on the right: that the project is saved (it is, at each
    /// change; undo and redo are in the Edit menu and the History panel), and export.
    pub fn title_right(&self, cx: &mut Context<Self>) -> AnyElement {
        let (_, export) = self.title_parts(cx);
        div()
            .flex()
            .items_center()
            .gap_3()
            .when(self.project.is_some(), |d| {
                d.child(div().text_size(px(12.)).text_color(if self.read_only() { tok::warn() } else { tok::text_tertiary() }).child(if self.read_only() { "Read-only" } else { "Saved" }))
            })
            .child(export)
            .into_any_element()
    }

    fn title_parts(&self, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let me = cx.entity().downgrade();
        let (ws, current) = (self.workspace.clone(), self.project.as_ref().map(|p| p.id));
        let name = self.project.as_ref().map_or("No project".to_string(), |p| p.name.clone());
        let picker = Button::new("ed-project").label(name).small().ghost().max_w(px(280.)).min_w_0().flex_shrink_1().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for p in ws.as_ref().map(|w| Project::list(w)).unwrap_or_default() {
                let (me, id) = (me.clone(), p.id);
                // (a newer Lightair's: opens read-only)
                let label = if p.newer { format!("{} · read-only", p.name) } else { p.name };
                menu = menu.item(PopupMenuItem::new(label).checked(current == Some(p.id)).on_click(move |_, _, cx| {
                    if let Some(me) = me.upgrade() {
                        me.update(cx, |this, cx| this.open_project(id, cx));
                    }
                }));
            }
            let (a, b, c, t) = (me.clone(), me.clone(), me.clone(), me.clone());
            menu.separator()
                .item(PopupMenuItem::new("New Project…").icon(ui::icon("plus")).on_click(move |_, _, cx| {
                    if let Some(me) = a.upgrade() {
                        me.update(cx, |this, cx| this.open_new_sheet(cx));
                    }
                }))
                .item(PopupMenuItem::new("Save as Template…").icon(ui::icon("layout-template")).disabled(current.is_none()).on_click(move |_, w, cx| {
                    if let Some(me) = t.upgrade() {
                        me.update(cx, |this, cx| this.start_template_naming(w, cx));
                    }
                }))
                .item(PopupMenuItem::new("Rename…").icon(ui::icon("pencil")).disabled(current.is_none()).on_click(move |_, w, cx| {
                    if let Some(me) = b.upgrade() {
                        me.update(cx, |this, cx| {
                            let id = this.project.as_ref().map(|p| p.id);
                            this.start_naming(id, w, cx)
                        });
                    }
                }))
                .separator()
                .item(PopupMenuItem::new("Delete Project").icon(ui::icon("trash")).disabled(current.is_none()).on_click(move |_, _, cx| {
                    if let Some(me) = c.upgrade() {
                        me.update(cx, |this, cx| this.delete_project(cx));
                    }
                }))
        });
        let export = match self.exporting {
            Some(p) => Button::new("ed-export")
                .label(format!("Exporting {:.0}%", p * 100.0))
                .small()
                .outline()
                .loading(true)
                .on_click(cx.listener(|this, _, _, cx| this.open_export(cx)))
                .into_any_element(),
            None => Button::new("ed-export")
                .label("Export…")
                .icon(ui::icon("upload"))
                .small()
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.open_export(cx)))
                .into_any_element(),
        };
        (picker.into_any_element(), export)
    }

    fn media_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = self.drag_hidden.clone();
        let ed = cx.entity().downgrade();
        // the cards share the panel's width: as many 122 px columns as fit, each stretched to fill
        // the row (its thumbnail keeping its shape), so no gap is left at the right
        let (card_w, thumb_h) = {
            const W: f32 = 122.0;
            const GAP: f32 = 8.0;
            let inner = self.media_bounds.borrow().map_or(0.0, |b| f32::from(b.size.width) - 24.0);
            if inner > W {
                let cols = ((inner + GAP) / (W + GAP)).floor().max(1.0);
                let w = ((inner - GAP * (cols - 1.0)) / cols).floor();
                (w, (w * 68.0 / W).round())
            } else {
                (W, 68.0)
            }
        };
        let card = |id: SharedString, title: String, detail: String, icon: &'static str, thumb: Option<PathBuf>, source: MediaSource, cx: &mut Context<Self>| {
            let drag = DraggedMedia::new(title.clone(), source.clone(), thumb.clone(), icon, &hidden);
            let (ed, menu_source, open_source) = (ed.clone(), source.clone(), source.clone());
            div()
                .id(id.clone())
                .flex()
                .flex_col()
                .gap_1()
                .w(px(card_w))
                .cursor_grab()
                // a double-click opens it in the source viewer (editor/source)
                .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    if ev.click_count() == 2 {
                        this.open_in_source(open_source.clone(), 0, cx);
                    }
                }))
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(thumb_h))
                        .rounded(px(6.))
                        .overflow_hidden()
                        .bg(tok::bg_canvas_well())
                        .flex()
                        .items_center()
                        .justify_center()
                        .map(|d| match thumb {
                            Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Cover)),
                            None => d.child(ui::icon(icon).size(px(20.)).text_color(tok::text_tertiary())),
                        })
                        .child(
                            div()
                                .id((id.clone(), 1usize))
                                .absolute()
                                .right(px(4.))
                                .bottom(px(4.))
                                .size(px(20.))
                                .rounded_full()
                                .bg(rgba(0x000000c0))
                                .border_1()
                                .border_color(rgba(0xffffff60))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|d| d.bg(rgba(0x000000ff)))
                                .child(ui::icon("plus").size(px(12.)).text_color(rgb(0xFFFFFF)))
                                .on_click(cx.listener(move |this, _, _, cx| this.add(source.clone(), None, None, cx))),
                        ),
                )
                .child(div().text_size(px(11.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(title))
                .child(div().text_size(px(10.)).text_color(tok::text_tertiary()).min_w_0().truncate().child(detail))
                .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
                .context_menu(move |m, _, cx| menus::media_menu(m, &ed, menu_source.clone(), cx))
        };
        let mut grid = div().flex().flex_wrap().gap_2();
        if let Some(studio_take) = self.opened_studio_take.clone() {
            // a studio_take opened: its parts, each on its own
            let parts = self.studio_take_parts.get(&studio_take.id).cloned().flatten();
            match parts {
                None => grid = grid.child(line("Reading the take…")),
                Some(parts) => {
                    for (n, p) in parts.into_iter().enumerate() {
                        let detail = match &p.media {
                            Some(m) if m.kind != MediaKind::Image => format!("{} · {}", p.what(), short(m.duration_ms)),
                            _ => p.what().to_string(),
                        };
                        use lightair_render::sequence::PartKind;
                        let thumb = match (&p.media, p.kind()) {
                            (Some(m), Some(PartKind::Picture)) => Some(m.path.clone()),
                            (_, Some(PartKind::Screen)) => self.library_thumb(&studio_take),
                            _ => None,
                        };
                        let icon = crate::library::part_icon(&p);
                        grid = grid.child(card(SharedString::from(format!("ed-part-{n}")), p.name.clone(), detail, icon, thumb, MediaSource::Part(Box::new(p)), cx));
                    }
                }
            }
        } else {
            // the kind picked and the words typed (in the title)
            let query = self.media_search.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).unwrap_or_default();
            let kind = self.media_kind;
            for (n, item) in self.library.iter().enumerate().filter(|(_, i)| kind.item(i.kind, i.files.first().map(|f| f.path.as_path())) && (query.is_empty() || i.title.to_lowercase().contains(&query))) {
                let detail = format!("{} · {}", item.kind.label(), item.duration_ms.map_or("—".into(), short));
                let thumb = self.library_thumb(item);
                let studio_take = (item.kind == Kind::StudioTake).then(|| item.clone());
                grid = grid.child(
                    div()
                        .relative()
                        .child(card(SharedString::from(format!("ed-lib-{n}")), item.title.clone(), detail, kind_icon(item.kind), thumb, MediaSource::Item(item.clone()), cx))
                        .when_some(studio_take, |d, studio_take| {
                            // a studio_take opens like a folder: its parts
                            d.child(
                                div()
                                    .id(("ed-open-take", n))
                                    .absolute()
                                    .left(px(4.))
                                    .top(px(44.))
                                    .h(px(20.))
                                    .px_1p5()
                                    .rounded(px(10.))
                                    .bg(rgba(0x000000c0))
                                    .border_1()
                                    .border_color(rgba(0xffffff60))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .cursor_pointer()
                                    .hover(|d| d.bg(rgba(0x000000ff)))
                                    .text_size(px(10.))
                                    .text_color(rgb(0xFFFFFF))
                                    .child(ui::icon("layers").size(px(11.)))
                                    .child("Parts")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_studio_take(studio_take.clone(), cx)
                                    })),
                            )
                        }),
                );
            }
        }
        let query = self.media_search.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        // (the words typed match a name, a bin or a tag)
        let matches = |m: &Media| {
            query.is_empty()
                || m.name.to_lowercase().contains(&query)
                || m.bin.as_ref().is_some_and(|b| b.to_lowercase().contains(&query))
                || m.tags.iter().any(|t| t.to_lowercase().contains(&query))
        };
        let view = self.media_view();
        let mut imported: Vec<Media> = self.view().map(|s| s.media.iter().filter(|m| m.item.is_none() && self.media_kind.medium(m.kind) && matches(m) && self.media_visible(m, &view)).cloned().collect()).unwrap_or_default();
        self.media_sorted(&mut imported, &view);
        // the list view: every medium of the project, with its facts
        let mut everything: Vec<Media> = if view.list { self.view().map(|s| s.media.iter().filter(|m| self.media_kind.medium(m.kind) && matches(m) && self.media_visible(m, &view)).cloned().collect()).unwrap_or_default() } else { Vec::new() };
        self.media_sorted(&mut everything, &view);
        // the project's own media, by bin (those in none first)
        let mut bins: Vec<Option<String>> = imported.iter().map(|m| m.bin.clone()).collect();
        bins.sort();
        bins.dedup();
        let mut own = div().flex().flex_col().gap_2();
        for bin in bins {
            let mut cards = div().flex().flex_wrap().gap_2();
            for (n, m) in imported.iter().enumerate().filter(|(_, m)| m.bin == bin) {
                let icon = match m.kind {
                    MediaKind::Video => "film",
                    MediaKind::Audio => "music",
                    MediaKind::Image => "image",
                    MediaKind::Composition => "film",
                };
                let thumb = (m.kind == MediaKind::Image).then(|| m.path.clone());
                // its tags under its length
                let detail = if m.tags.is_empty() { short(m.duration_ms) } else { format!("{} · {}", short(m.duration_ms), m.tags.join(", ")) };
                cards = cards.child(card(SharedString::from(format!("ed-imp-{n}")), m.name.clone(), detail, icon, thumb, MediaSource::Media(m.id), cx));
            }
            own = own.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when_some(bin, |d, b| d.child(div().flex().items_center().gap_1().pt_1().text_size(px(11.)).text_color(tok::text_secondary()).child(ui::icon("folder").flex_none().size(px(12.))).child(div().min_w_0().truncate().child(b))))
                    .child(cards),
            );
        }
        let body = match self.opened_studio_take.clone() {
                Some(studio_take) => div()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .pt_2()
                            .pb_1()
                            .child(ui::icon_button("ed-take-back", "arrow-left", tok::text_secondary()).on_click(cx.listener(|this, _, _, cx| {
                                this.opened_studio_take = None;
                                cx.notify();
                            })))
                            .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(studio_take.title.clone()))
                            .child(ui::info("ed-take-tip", "Its parts: drag one onto a track, or add it with +. Each keeps its place in the take's scene."))
                            .child(Button::new("ed-take-all").label("Add all").icon(ui::icon("plus")).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                                this.add(MediaSource::Item(studio_take.clone()), None, None, cx)
                            }))),
                    )
                    .child(div().pt_2().child(grid)),
                None => div()
                    .child(self.media_filters(cx))
                    .child(self.media_toolbar(cx))
                    .children(self.media_naming.as_ref().map(|(_, tags, input)| {
                        div().flex().flex_col().gap_1().pt_2().child(label(if *tags { "TAGS" } else { "NEW BIN" })).child(TextInput::new(input).small())
                    }))
                    .when(view.list, |d| d.child(heading("IN THIS PROJECT")).child(if everything.is_empty() { div().child(line("Nothing matches.")) } else { self.media_rows(&everything, cx) }))
                    .child(heading("THIS WORKSPACE"))
                    .child(if self.library.is_empty() { line("Recordings, takes and clips appear here.") } else { grid })
                    .when(!imported.is_empty() && !view.list, |d| d.child(heading("IMPORTED")).child(own)),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            // files and folders from Finder (a composition's folder too): kept in the project
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(tok::bg_raised()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if this.project.is_none() {
                    this.new_project("Untitled", cx);
                }
                let (paths, tx) = (paths.paths().to_vec(), this.tx.clone());
                std::thread::spawn(move || Self::read_files(paths, Put::Keep, tx));
            }))
            .children(self.offline_banner(cx))
            .child({
                // the list's width, for the cards (a change asks for one more frame)
                let bounds = self.media_bounds.clone();
                div()
                    .id("ed-media")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .scroll_y("ed-media")
                    .px_3()
                    .pb_3()
                    .pt_1()
                    .child(
                        canvas(
                            move |b, window, _| {
                                let changed = bounds.borrow().map(|o| o.size.width) != Some(b.size.width);
                                *bounds.borrow_mut() = Some(b);
                                if changed {
                                    window.refresh();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .child(body)
            })
            .child(self.cant_read_note(cx))
            .children(self.proxy_strip(cx))
    }

    /// The Effects panel: what changes a clip, one kind at a time (Video: the colour looks and
    /// the effects; Frames; Transitions); a search over the kind's cards; for Video, chips that
    /// jump to each section; and what a click changes. (Text has its panel; sound is media.)
    fn looks_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // (the effects are in the Inspector now: editor/fx_inspector)
        let rows: [&[(&'static str, LeftTab)]; 1] = [&[("Frames", LeftTab::Frames)]];
        let mut kinds = div().flex().flex_col().gap(px(2.)).p(px(2.)).rounded(px(8.)).bg(tok::bg_app());
        for (r, row) in rows.into_iter().enumerate() {
            let mut line = div().flex().gap(px(2.));
            for (n, (name, tab)) in row.iter().copied().enumerate() {
                let on = self.left == tab;
                let id = ElementId::Name(SharedString::from(format!("ed-looks-kind-{r}-{n}")));
                let now = std::time::Instant::now();
                let e = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
                let v = e.value(now);
                line = line.child(
                    div()
                        .id(id)
                        // in equal thirds
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .bg(ui::motion::mix_color(tok::bg_app().opacity(0.0), tok::bg_selected(), v))
                        .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), v))
                        .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .when(!on, |d| d.hover(|d| d.text_color(tok::text())))
                        .child(name)
                        .child(ui::motion::ticking(e.moving(now)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.left = tab;
                            this.looks_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        })),
                );
            }
            kinds = kinds.child(line);
        }
        let query = self.looks_search.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let search = self.looks_search.as_ref().map(|i| TextInput::new(i).small().cleanable(true).prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary())));
        // effects: the categories as chips, each scrolling to its section
        let chips = (self.left == LeftTab::Effects && query.is_empty()).then(|| {
            let mut row = div().id("ed-looks-chips").flex().gap_1().overflow_x_scroll();
            let names = std::iter::once("Colour looks").chain(self.effect_categories("").into_iter().map(|c| c.name()));
            for (n, name) in names.enumerate() {
                row = row.child(
                    div()
                        .id(("ed-looks-chip", n))
                        .flex_none()
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(px(11.))
                        .border_1()
                        .border_color(tok::border())
                        .text_size(px(11.))
                        .text_color(tok::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.text_color(tok::text()).border_color(tok::border_strong()))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.looks_scroll.scroll_to_item(n);
                            cx.notify();
                        })),
                );
            }
            // a soft edge where the row runs on past the panel
            div()
                .relative()
                .child(row)
                .child(div().absolute().top_0().bottom_0().right_0().w(px(24.)).bg(linear_gradient(90., linear_color_stop(tok::bg_panel().opacity(0.0), 0.), linear_color_stop(tok::bg_panel(), 1.))))
        });
        // what a click changes, for the kinds that change a clip, with how it works in the ⓘ
        let hint = match self.left {
            LeftTab::Effects => Some("Click to add one to the clip (again to take it off), or drag it onto a clip, or onto a track's header for the whole track. A clip has one colour look at a time: fine-tune it in Adjust."),
            LeftTab::Frames => Some("Click to put the clip's picture in a frame, or drag it onto a clip. Set its finish, shadow and theme in the inspector's Frame tab."),
        };
        let applies = hint.map(|hint| {
            let target = self.look_targets_label();
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(11.))
                .text_color(tok::text_tertiary())
                .child("Applies to")
                .child(match target {
                    Some(name) => div().min_w_0().h(px(18.)).px_1p5().flex().items_center().rounded(px(4.)).bg(tok::bg_selected()).text_color(tok::text()).child(div().min_w_0().truncate().child(name)),
                    None => div().child("nothing at the playhead"),
                })
                .child(div().flex_1())
                .child(crate::ui::info(SharedString::from(format!("ed-looks-hint-{:?}", self.left as u8)), hint))
        });
        let cols = if self.looks_width.get() < 250.0 { 2 } else { 3 };
        let body = match self.left {
            LeftTab::Effects => self.effects_tab(&query, cols, cx),
            LeftTab::Frames => self.frames_tab(&query, cols, cx),
        };
        let empty = !query.is_empty() && matches!(self.left, LeftTab::Effects | LeftTab::Frames) && match self.left {
            LeftTab::Effects => !self.effects_match(&query),
            _ => false,
        };
        // the panel's width, measured as it's laid out: crossing 250 points draws it again with
        // the other number of columns
        let width = self.looks_width.clone();
        let me = cx.entity().downgrade();
        let measure = canvas(
            move |b, _, cx| {
                let w = f32::from(b.size.width);
                let before = width.replace(w);
                if (before < 250.0) != (w < 250.0) {
                    let me = me.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(measure)
            .child(div().flex_none().flex().flex_col().gap_2().px_3().pt_2().pb_1().child(kinds).children(search).children(chips).children(applies))
            .child(
                body.id("ed-looks")
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_3()
                    .pt_1()
                    .when(empty, |d| d.child(line(format!("No looks match “{query}”."))))
                    .scroll_y_with("ed-looks", &self.looks_scroll),
            )
    }

    /// Whether the player's frames are under the main window's UI now (Windows), the canvas's
    /// panel left clear over them.
    pub(super) fn presented_under(&self) -> bool {
        !self.canvas_away && matches!(self.preview, Some(Picture::Presented(_)))
    }

    fn player(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let presented_size = match &self.preview {
            Some(Picture::Presented(size)) => Some(*size),
            _ => None,
        };
        let presented = presented_size.is_some();
        let duration = self.seq().map_or(0, |s| s.duration_ms());
        let size = self.seq().map_or((1920, 1080), |s| s.size);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .m_2()
                    .rounded(px(6.))
                    .overflow_hidden()
                    // Windows: the frames are under the UI (with their own black behind them)
                    .when(!presented, |d| d.bg(rgb(0x000000)))
                    .child({
                        let (cell, bounds) = (self.player_px.clone(), self.player_bounds.clone());
                        let native = self.native.clone();
                        canvas(
                            move |b, window, _| {
                                cell.set((f32::from(b.size.width) * window.scale_factor(), f32::from(b.size.height) * window.scale_factor()));
                                *bounds.borrow_mut() = Some(b);
                                if let Some(n) = native.borrow_mut().as_mut() {
                                    n.place_player(presented_size.map(|frame| (b, frame)));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    })
                    .when_some(self.preview.clone(), |d, p| d.child(p.element()))
                    .children(self.cant_read_frame())
                    .children(self.arriving_frame())
                    .children(self.stage_overlay())
                    // (over the picked clip's frame)
                    .children(self.comp_rendering_line())
                    .children(self.canvas_text_field(cx))
                    .when(self.hiding, |d| d.cursor_crosshair())
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        this.focus_source(false, cx);
                        this.stage_down(ev.position, ev.click_count, window, cx)
                    }))
                    .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, cx| this.menu_pick_stage(ev.position, cx)))
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                        if this.stage_drag.is_some() {
                            this.stage_move(ev.position, cx);
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.stage_up(cx)))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.stage_up(cx)))
                    .context_menu({
                        let ed = cx.entity().downgrade();
                        move |m, _, cx| menus::clip_menu(m, &ed, cx)
                    })
                    .when(self.project.is_none(), |d| {
                        d.flex().items_center().justify_center().child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap_2()
                                .child(div().text_color(tok::text_secondary()).child("No project open"))
                                .child(Button::new("ed-first").label("New project").small().primary().on_click(cx.listener(|this, _, _, cx| this.open_new_sheet(cx)))),
                        )
                    }),
                    ),
                    ),
            )
            // the transport bar: one 44 px row, the timecode left, the transport centred on the
            // bar, viewing right (docs/plans/transport-bar.md)
            .child({
                let width = self.player_bounds.borrow().map_or(1200.0, |b| f32::from(b.size.width));
                let narrow = width < 700.0;
                // tight: the marked length takes the whole length's place; too tight for it (a
                // canvas beside the Source panel), the ruler's marks say it
                let marked = self.marked_length().filter(|_| width >= 600.0);
                let whole = (width >= 600.0 && (marked.is_none() || width >= 1000.0)).then_some(duration);
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(44.))
                    .px_3()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .flex_basis(px(0.))
                            .min_w_0()
                            .items_center()
                            .overflow_hidden()
                            .child(self.timecode_readout(whole))
                            .children(marked),
                    )
                    .child(self.transport(narrow, cx))
                    .child(
                        div()
                            .flex_1()
                            .flex_basis(px(0.))
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_1()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(self.playback_controls(cx))
                            .when(!narrow, |d| d.child(format!("{}×{}", size.0, size.1))),
                    )
            })
    }

    fn inspector(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let clip = self.selected.and_then(|c| self.seq().and_then(|s| s.clip(c)).cloned());
        let media = clip.as_ref().and_then(|c| self.medium(c.media).cloned());
        let mut body = div().flex().flex_col().gap_2().px_3().pb_4();
        // the head and the tabs stay; the sections scroll under them
        let mut head: Option<AnyElement> = None;
        let mut tab_row: Option<AnyElement> = None;
        if let Some((h, b)) =
            self.transition_inspector(cx)
                .or_else(|| self.source_inspector())
                .or_else(|| self.screen_zoom_inspector(cx))
                .or_else(|| self.zoom_inspector(cx))
                .or_else(|| self.layout_inspector(cx))
                .or_else(|| self.track_inspector(cx))
        {
            head = Some(h);
            body = b;
        } else {
        match (clip, media) {
            // an adjustment layer: what it does to everything under it
            (Some(c), _) if c.adjustment => {
                let mut tabs = vec![("Adjust", InspectorTab::Filter), ("Compose", InspectorTab::Compose)];
                if !c.effects.is_empty() {
                    tabs.push(("Effects", InspectorTab::Effects));
                }
                let tab = if tabs.iter().any(|t| t.1 == self.tab) { self.tab } else { InspectorTab::Filter };
                head = Some(self.inspector_head("layers", "Adjustment layer".into(), format!("Over everything under it · {}", short(c.len_ms()))));
                tab_row = Some(self.tab_bar(&tabs, tab, cx));
                body = match tab {
                    InspectorTab::Compose => self.compose_section(&c, body, cx),
                    InspectorTab::Effects => self.effects_section(&c, body, cx),
                    _ => {
                        let body = body
                            .child(self.keyed(&c, "opacity", "Opacity", std::rc::Rc::new(|v| format!("{:.0}%", v * 100.0)), 0.1, (0.0, 1.0), cx));
                        self.grade_section(&c, self.filter_section(&c, body, cx), cx)
                    }
                };
            }
            // a compound clip: on a sound track, its sound; on a picture track, its picture too
            (Some(c), None) if c.compound.is_some() => {
                let on_sound = self.seq().and_then(|s| s.find(c.id)).is_some_and(|(ti, _)| self.seq().is_some_and(|s| s.tracks[ti].kind == TrackKind::Audio));
                let tabs: Vec<(&'static str, InspectorTab)> = if on_sound {
                    vec![("Audio", InspectorTab::Audio)]
                } else if c.is_scene() {
                    // (its sound is the recording's, on tracks of its own)
                    let mut tabs = vec![("Video", InspectorTab::Video), ("Speed", InspectorTab::Speed), ("Adjust", InspectorTab::Filter), ("Compose", InspectorTab::Compose)];
                    if c.transition.is_some() {
                        tabs.push(("Transition", InspectorTab::Transition));
                    }
                    tabs
                } else {
                    vec![("Video", InspectorTab::Video), ("Audio", InspectorTab::Audio), ("Adjust", InspectorTab::Filter), ("Compose", InspectorTab::Compose)]
                };
                let tab = if tabs.iter().any(|t| t.1 == self.tab) { self.tab } else { tabs[0].1 };
                let name = self.view().map_or_else(|| "Compound clip".to_string(), |v| docked::clip_name(&v, &c));
                head = Some(self.inspector_head(if on_sound { "audio-lines" } else { "layers" }, name, format!("{} · {}", if c.is_scene() { "Scene" } else { "Compound clip" }, short(c.len_ms()))));
                tab_row = Some(self.tab_bar(&tabs, tab, cx));
                body = match tab {
                    InspectorTab::Audio => self.audio_section(&c, None, body, cx),
                    InspectorTab::Filter => self.grade_section(&c, self.filter_section(&c, body, cx), cx),
                    InspectorTab::Compose => self.compose_section(&c, body, cx),
                    InspectorTab::Transition => self.transition_section(&c, body, cx),
                    InspectorTab::Speed => self.speed_section(&c, body, cx),
                    _ => self.transform_section(&c, body, cx),
                };
                // (Open and Break Apart are in its menu; open it from here too)
                let cid = c.id;
                body = body.child(
                    div().flex().gap_2().pt_2().child(
                        Button::new("ed-open-compound").label("Open").icon(ui::icon("square-arrow-out-up-right")).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| this.open_compound(cid, cx))),
                    ).when(!c.is_scene(), |d| d.child(
                        Button::new("ed-break-apart").label("Break apart").icon(ui::icon("ungroup")).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| this.break_apart(cid, cx))),
                    )),
                );
            }
            (Some(c), None) if c.content.is_some() => {
                let name = match &c.content {
                    Some(Content::Shape(_)) => "Shape",
                    _ => "Text",
                };
                let mut tabs = vec![(name, InspectorTab::Text), ("Transform", InspectorTab::Video), ("Animation", InspectorTab::Animation)];
                if !c.effects.is_empty() {
                    tabs.push(("Effects", InspectorTab::Effects));
                }
                if c.frame.is_some() {
                    tabs.insert(2, ("Frame", InspectorTab::Frame));
                }
                if c.transition.is_some() {
                    tabs.push(("Transition", InspectorTab::Transition));
                }
                let tab = if tabs.iter().any(|t| t.1 == self.tab) { self.tab } else { InspectorTab::Text };
                let icon = if matches!(c.content, Some(Content::Shape(_))) { "shapes" } else { "type" };
                head = Some(self.inspector_head(icon, self.view().map(|v| docked::clip_name(&v, &c)).unwrap_or_default(), format!("{name} · {}", short(c.len_ms()))));
                tab_row = Some(self.tab_bar(&tabs, tab, cx));
                body = match tab {
                    InspectorTab::Video => self.transform_section(&c, body, cx),
                    InspectorTab::Effects => self.effects_section(&c, body, cx),
                    InspectorTab::Transition => self.transition_section(&c, body, cx),
                    InspectorTab::Animation => self.animation_section(&c, body, cx),
                    InspectorTab::Frame => self.frame_section(&c, body, cx),
                    _ => self.content_section(&c, body, cx),
                };
            }
            // a composition clip: its variables, problems, folder and bake first (editor/comp_ui)
            (Some(c), Some(m)) if m.kind == MediaKind::Composition => {
                let (h, t, b) = self.composition_inspector(&c, &m, body, cx);
                head = Some(h);
                tab_row = Some(t);
                body = b;
            }
            (Some(c), Some(m)) => {
                let studio_take = m.studio_take.is_some();
                let audio = m.kind == MediaKind::Audio;
                let mut tabs: Vec<(&'static str, InspectorTab)> = Vec::new();
                if !audio {
                    tabs.push(("Video", InspectorTab::Video));
                }
                // a video whose sound is on its own track: that clip has the sound's controls
                let sound_apart = !audio && c.muted && c.link.is_some();
                if !sound_apart {
                    tabs.push(("Audio", InspectorTab::Audio));
                }
                tabs.push(("Speed", InspectorTab::Speed));
                if !audio {
                    tabs.extend([("Animation", InspectorTab::Animation), ("Adjust", InspectorTab::Filter), ("Compose", InspectorTab::Compose)]);
                    // its effects, right after Video (every video clip has the tab: editor/fx_inspector)
                    tabs.insert(1, ("Effects", InspectorTab::Effects));
                    if c.transition.is_some() {
                        tabs.push(("Transition", InspectorTab::Transition));
                    }
                    // (right after Video, so it's never cut off at the row's end)
                    if c.frame.is_some() {
                        tabs.insert(1, ("Frame", InspectorTab::Frame));
                    }
                }
                if studio_take {
                    tabs.push(("Screen", InspectorTab::Screen));
                }
                let tab = if tabs.iter().any(|t| t.1 == self.tab) { self.tab } else { tabs[0].1 };
                let (icon, what) = match (studio_take, m.kind) {
                    (true, _) => ("mouse-pointer-2", "Raw recording"),
                    (_, MediaKind::Audio) => ("audio-lines", "Sound"),
                    (_, MediaKind::Image) => ("image", "Picture"),
                    _ => ("video", "Video"),
                };
                // a multicam cut: the multicam and the angle it shows
                let (icon, what) = if c.angle.is_some() { ("layout-grid", "Multicam") } else { (icon, what) };
                let shown_name = self.angle_name(&c).unwrap_or_else(|| lightair_render::scene_clips::own_name(&m).to_string());
                let head_row = self.inspector_head(icon, shown_name, format!("{what} · {}", short(c.len_ms())));
                // a file that can't be read: why, and Replace file…, under the head
                head = Some(match self.cant_read_card(&m, cx) {
                    Some(card) => div().flex().flex_col().child(head_row).child(card).into_any_element(),
                    None => head_row,
                });
                tab_row = Some(self.tab_bar(&tabs, tab, cx));
                let cid = c.id;
                // its motion being tracked: that, over the tabs' sections
                let tracking_here = self.tracking.as_ref().is_some_and(|t| t.clip == cid);
                match tab {
                    _ if tracking_here => {
                        if let Some(b) = self.tracking_card(&c, body, cx) {
                            body = b;
                        } else {
                            body = div();
                        }
                    }
                    // (what places the picture: its background, stabilising and grade are effects)
                    InspectorTab::Text | InspectorTab::Video | InspectorTab::Composition => body = self.crop_section(&c, self.hidden_section(&c, self.camera_role_section(&c, self.transform_section(&c, self.angle_section(&c, self.recorded_rate_section(&c, body, cx), cx), cx), cx), cx), cx),
                    InspectorTab::Filter => body = self.filter_section(&c, body, cx),
                    InspectorTab::Compose => body = self.compose_section(&c, self.reframe_section(&c, body, cx), cx),
                    InspectorTab::Effects => body = self.effects_section(&c, body, cx),
                    InspectorTab::Transition => body = self.transition_section(&c, body, cx),
                    InspectorTab::Animation => body = self.animation_section(&c, body, cx),
                    InspectorTab::Frame => body = self.frame_section(&c, body, cx),
                    InspectorTab::Audio => body = self.audio_section(&c, Some(&m), body, cx),
                    InspectorTab::Speed => body = self.speed_section(&c, body, cx),
                    InspectorTab::Screen => {
                        body = self.take_look_section(&m, body, cx);
                        // (in "Zoom and clicks", for a screen that has it)
                        if m.screen.is_none() {
                            body = self.take_keys_section(&m, body, cx);
                            body = self.take_clicks_section(&m, body, cx);
                        }
                    }
                }
            }
            _ => {
                body = self.canvas_section(body, cx);
                body = self.proxies_section(body, cx);
            }
        }
        }
        // a key's curve being shaped: over the sections
        let curve = self.selected.and_then(|id| self.seq()?.clip(id).cloned()).and_then(|c| self.curve_editor(&c, cx));
        let body = match curve {
            Some(c) => div().flex().flex_col().gap_2().child(div().px_3().pt_2().child(c)).child(body),
            None => body,
        };
        let head = head.unwrap_or_else(|| {
            let name = self.canvas_label().unwrap_or_else(|| "No project".into());
            self.inspector_head("monitor", name, self.seq().map_or(String::new(), |s| format!("Canvas · {}×{} · {}", s.size.0, s.size.1, short(s.duration_ms()))))
        });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(head)
            .children(tab_row)
            .child(div().id("ed-inspector").flex_1().min_h_0().scroll_y_with("ed-inspector", &self.inspector_scroll).child(body))

    }

    /// The timeline's tracks, their headers and clips.
    fn timeline_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let ed = cx.entity().downgrade();
        let pps = self.pps();
        let media: &[Media] = self.project.as_ref().map_or(&[], |p| &p.media);
        let Some(seq) = self.seq() else { return div().into_any_element() };
        // the clips by their link (each one's linked partners found once a draw)
        let mut by_link: std::collections::HashMap<Id, Vec<&lightair_render::sequence::Clip>> = Default::default();
        for c in seq.tracks.iter().flat_map(|t| t.clips.iter()) {
            if let Some(link) = c.link {
                by_link.entry(link).or_default().push(c);
            }
        }
        let mut rows = div().flex().flex_col();
        // the take's cameras, A first (their tracks say which they are)
        let cameras = seq.cameras();
        // a track being moved by its ⋮⋮: the others make room (editor/track_ui)
        let move_layout = self.move_layout();
        let (mut row_top, mut shifting) = (0.0f32, false);
        for (ti, track) in seq.tracks.iter().enumerate() {
            let h = self.row_h(track);
            let (shift, eased) = self.row_shift(ti, track.id, move_layout.as_ref());
            shifting |= eased;
            let this_top = row_top;
            row_top += h;
            let lifted = move_layout.as_ref().is_some_and(|l| l.from == ti);
            // its clips' height (under them: their inner lanes, when a composition's are open)
            let base_h = self.base_row_h(track);
            // its name (or what it is: "Video 2", "Sound 1"; captions say so)
            let name = if track.captions { "Captions".to_string() } else { docked::track_name(seq, ti) };
            // a picture track of a take's cameras: which camera it is (A, B…), under its name
            let camera = (track.kind == TrackKind::Video)
                .then(|| track.clips.iter().find(|c| c.role == Some(lightair_render::sequence::TakeRole::Camera)))
                .flatten()
                .and_then(|c| cameras.iter().position(|m| *m == c.media))
                .map(|i| format!("Camera {}", (b'A' + i.min(25) as u8) as char));
            let toggle = |icon: &'static str, on: bool, id: usize, f: fn(&mut Self, usize, &mut Context<Self>), cx: &mut Context<Self>| {
                // (narrower than a toolbar's: the name gets the room)
                ui::icon_button(("ed-tr", ti * 4 + id), icon, if on { tok::text_tertiary() } else { tok::text_secondary() })
                    .size(px(18.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // (the header's own click picks the track: not this one)
                        cx.stop_propagation();
                        f(this, ti, cx)
                    }))
            };
            // M and S on a sound track: lit when on
            let letter = |label: &'static str, on: bool, id: usize, f: fn(&mut lightair_render::sequence::Track), cx: &mut Context<Self>| {
                div()
                    .id(("ed-tr-ms", ti * 4 + id))
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .when(on, |d| d.bg(tok::text()).text_color(tok::bg_app()))
                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_selected())))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // (the header's own click picks the track: not this one)
                        cx.stop_propagation();
                        this.change(|s| if let Some(t) = s.tracks.get_mut(ti) { f(t) }, cx)
                    }))
            };
            let level = self.levels.get(&track.id).copied();
            // picked by its header: lighter, its colour edge thicker, its name bold, its lane
            // washed in its colour (editor/track_ui)
            let (tid, picked) = (track.id, self.track_picked(track.id));
            let tcolour = track_ui::track_colour(seq, ti);
            // its lane's wash, easing in as it's picked
            let (wash, washing) = track_ui::track_wash(track.id, tcolour, picked);
            shifting |= washing;
            let name_el: AnyElement = match self.track_name_field(tid, cx) {
                Some(field) => field,
                // (cut only when it truly doesn't fit; the whole name on hover)
                None => div()
                    .id(("ed-track-name", ti))
                    .truncate()
                    .text_size(px(12.))
                    .font_weight(if picked { FontWeight::BOLD } else { FontWeight::MEDIUM })
                    .text_color(if track.hidden || track.muted { tok::text_tertiary() } else { tok::text() })
                    .tooltip(ui::tip(name.clone()))
                    .child(name)
                    .into_any_element(),
            };
            let header = div()
                .id(("ed-track-head", ti))
                .relative()
                .flex()
                .items_center()
                .gap_0p5()
                .w(px(HEADER_W))
                .flex_none()
                .h(px(base_h))
                .overflow_hidden()
                .pl(px(if picked { 9.0 } else { 7.0 }))
                .pr_1()
                .when(picked, |d| d.bg(rgb(0x2A2A30)))
                .child(div().absolute().left_0().top_0().bottom_0().w(px(if picked { 5.0 } else { 3.0 })).bg(rgb(tcolour)))
                // its ⋮⋮: dragged to move it among its kind
                .child(
                    div()
                        .id(("ed-track-grip", ti))
                        .flex_none()
                        .cursor(CursorStyle::OpenHand)
                        .child(ui::icon("grip-vertical").size(px(12.)).text_color(tok::text_tertiary()))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.begin_track_move(ti, ev.position, this_top, cx);
                        })),
                )
                .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.start_track_rename(ti, window, cx);
                    } else {
                        let m = ev.modifiers();
                        this.pick_track(tid, m.shift || m.platform, cx);
                    }
                }))
                // its name across the header with its controls under it, where the track is tall
                // enough (as it starts); on a short one, all in a line
                .map(|d| {
                    // the source's patch and the target (editor/source)
                    let patch = (!track.captions).then(|| self.patch_boxes(ti, track, cx));
                    // a picture track's S: only it (and other soloed ones) drawn; its effects are
                    // in the Track Inspector
                    let solo = letter("S", track.solo, 3, |t| t.solo = !t.solo, cx);
                    let shown = match track.kind {
                        TrackKind::Video => [solo.into_any_element(), toggle(if track.hidden { "eye-off" } else { "eye" }, track.hidden, 0, |this, ti, cx| this.toggle_hidden(ti, cx), cx).into_any_element()],
                        TrackKind::Audio => [letter("M", track.muted, 1, |t| t.muted = !t.muted, cx).into_any_element(), solo.into_any_element()],
                    };
                    let lock = toggle(if track.locked { "lock" } else { "lock-open" }, track.locked, 2, |this, ti, cx| this.change(|s| if let Some(t) = s.tracks.get_mut(ti) { t.locked = !t.locked }, cx), cx);
                    // a sound track's level while it plays
                    let meter = (track.kind == TrackKind::Audio).then(|| mixer::level_bar(level.unwrap_or((0.0, 0.0)), 48.0));
                    let camera = camera.map(|c| div().flex_none().text_size(px(10.)).text_color(tok::text_tertiary()).child(c));
                    if base_h >= HEAD_ROWS_H {
                        return d.child(
                            div()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap_0p5()
                                .flex_1()
                                .min_w_0()
                                .child(div().flex().items_center().gap_1p5().pr_1().child(div().flex_1().min_w_0().child(name_el)).children(camera))
                                .child(div().flex().items_center().gap_0p5().children(patch).children(meter).child(div().flex_1()).children(shown).child(lock)),
                        );
                    }
                    d.children(patch).child(div().flex_1().min_w_0().child(name_el)).children(shown).child(lock)
                })
                // an effect or a filter dragged from the Looks panel onto it: on the whole track
                .when(track.kind == TrackKind::Video && !track.captions, |d| {
                    d.drag_over::<grids::DraggedLook>(|s, _, _, _| s.bg(tok::bg_selected()))
                        .on_drop(cx.listener(move |this, l: &grids::DraggedLook, _, cx| this.apply_track_look(ti, l.look, cx)))
                })
                .context_menu({
                    let ed = ed.clone();
                    move |m, window, cx| menus::track_menu(m, &ed, ti, window, cx)
                });
            let mut lane = div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .when_some(wash, |d, w| d.bg(w))
                .when(self.tool == tools::Tool::Split, |d| d.cursor(CursorStyle::ResizeColumn));
            let mut badges = Vec::new();
            for c in &track.clips {
                let m = lightair_render::sequence::media_of(media, c.media);
                let left = self.x_of(c.start_ms);
                let width = (c.len_ms() as f32 / 1000.0 * pps).max(4.0);
                if left > self.shown_w() || left + width < 0.0 {
                    continue;
                }
                let selected = self.is_picked(c.id);
                // a file that can't be read: hatched, in the error colour, with a ⚠
                let broken = c.content.is_none() && m.is_some_and(|m| self.why_unreadable(m).is_some());
                // a guest's file still coming (editor/guest_files): what's here, the rest striped
                let arriving = m.filter(|m| c.content.is_none() && m.arriving());
                // a composition's marks in its name strip (editor/comp_ui)
                let comp_start = m.filter(|_| Self::is_comp(m) && !broken).map(|m| self.comp_strip_start(c, m, cx));
                let comp_end = m.filter(|_| Self::is_comp(m) && !broken).and_then(|m| self.comp_strip_end(c, m));
                let colour = match (track.kind, &c.content, m.and_then(|m| m.studio_take.as_ref())) {
                    (TrackKind::Audio, _, _) => rgb(0x1E4E8C),
                    _ if c.adjustment => rgb(0x52525B),
                    // a privacy cut: near black, as what it shows
                    _ if c.cover.is_some() => rgb(0x27272A),
                    _ if c.angle.is_some() => rgb(0x0369A1),
                    _ if c.is_scene() => rgb(scene_view::COLOUR),
                    (_, Some(Content::Text(_)), _) => rgb(0xB45309),
                    (_, Some(Content::Shape(_)), _) => rgb(0xBE185D),
                    (_, _, Some(_)) => rgb(0x6D28D9),
                    // a web composition: olive (editor/lanes)
                    _ if Self::is_comp(m) => rgb(lanes::OLIVE),
                    _ => rgb(0x0E7C86),
                };
                // linked: a link before its name (underlined), and how far out of step it is with
                // its partner of the same file, if it is
                let partners: Vec<&lightair_render::sequence::Clip> =
                    c.link.and_then(|l| by_link.get(&l)).map(|all| all.iter().copied().filter(|p| p.id != c.id).collect()).unwrap_or_default();
                // (a privacy cut's cover goes with what's linked with it, not the other way)
                let linked = !partners.is_empty() && c.cover.is_none();
                // (its partner at the same time: a file cut in pieces, a guest's around a pause,
                // has partners elsewhere that aren't out of step)
                let of_file = c.content.is_none() && c.compound.is_none();
                let slip: Option<i64> = partners.iter().filter(|_| of_file).find(|p| p.media == c.media && p.start_ms < c.end_ms() && c.start_ms < p.end_ms()).map(|p| (c.start_ms as i64 - (c.in_ms as f64 / c.speed.max(0.05) as f64) as i64) - (p.start_ms as i64 - (p.in_ms as f64 / p.speed.max(0.05) as f64) as i64)).filter(|d| d.abs() > 20);
                let title = match (&c.content, m) {
                    _ if c.adjustment => "Adjustment layer".to_string(),
                    _ if c.cover.is_some() => lightair_render::covers::NAME.to_string(),
                    // a multicam cut: the multicam and the angle it shows
                    _ if c.angle.is_some() => self.angle_name(c).unwrap_or_else(|| "Multicam".into()),
                    // (a recording's shape: the object it was)
                    (Some(Content::Shape(_)), _) if c.was.is_some() => c.was.as_ref().map(|w| w.name.clone()).unwrap_or_default(),
                    (Some(content), _) => looks::content_name(content),
                    (None, Some(m)) => match c.stream.and_then(|n| m.tracks.get(n as usize)) {
                        Some(track) => format!("{} · {track}", m.name),
                        // (a recording's: what it is; the project's media say of which)
                        None => lightair_render::scene_clips::own_name(m).to_string(),
                    },
                    // a compound clip: its compound's name
                    (None, None) => match c.compound.and_then(|id| self.project.as_ref()?.compound(id)) {
                        Some(inner) => inner.name.clone(),
                        None => "Missing".into(),
                    },
                };
                let pps_ = pps;
                // a picture's keys, white across the middle of its frames, picked ones red (a
                // sound clip's volume keys are its envelope's dots)
                let picked_keys = self.picked_keys(c.id).to_vec();
                let diamonds: Vec<(f32, bool)> = if track.kind == TrackKind::Audio {
                    Vec::new()
                } else {
                    c.key_times().into_iter().map(|k| (k as f32 / 1000.0 * pps_, picked_keys.iter().any(|p| p.abs_diff(k) < 40))).collect()
                };
                // what its keys move, and how many there are (after its name, at the header's right)
                let summary = clip_keys::keys_summary(c, track.kind == TrackKind::Audio);
                let colour: Hsla = if broken { tok::bg_raised() } else { colour.into() };
                // under the header: what grows with the track
                let body_h = (base_h - 10.0 - CLIP_HEAD).max(4.0);
                let wave = if track.kind == TrackKind::Audio && !broken { self.wave(c, m, left, width, body_h) } else { None };
                // a ducked clip: how far down it goes, over time
                let duck_line = self.duck_line(c, left, width, body_h);
                // a take's screen: its zooms in a band under its frames (editor/screen_zooms)
                let band = if track.kind == TrackKind::Video && !broken { self.zoom_band(c, width, track.locked, cx) } else { None };
                let frames_h = if band.is_some() { (body_h - screen_zooms::BAND_H).max(4.0) } else { body_h };
                let strip = if track.kind == TrackKind::Video && c.content.is_none() && !broken { self.filmstrip(c, m, left, width, frames_h, colour) } else { None };
                // a transition straddles the cut before the clip
                // a transition over the cut before it (editor/trans_ui)
                {
                    let (top, height) = Self::transition_body(base_h);
                    badges.extend(self.transition_block(c, top, height, cx));
                }
                let (cid, start, locked) = (c.id, c.start_ms, track.locked);
                // fades: shaded ends; the selected clip's handles and, for sound, its volume line
                let (fin, fout) = (c.fade_in_ms as f32 / 1000.0 * pps, c.fade_out_ms as f32 / 1000.0 * pps);
                let is_audio = track.kind == TrackKind::Audio;
                let mut extras: Vec<AnyElement> = Vec::new();
                extras.extend(arriving.map(|m| Self::arriving_overlay(m, c, width)));
                extras.extend(self.clip_flags(c, cx));
                extras.extend(self.scene_ticks(c));
                // a clip whose words were changed: its mark after its name (editor/fix_word)
                let changed = self.words_changed_chip(c, cx);
                // a composition clip's frames ready in the preview cache: a bar along its foot
                if Self::is_comp(m) && !broken {
                    extras.extend(self.comp_ready_bar(c.id));
                }
                // fades: what each takes away, shaded dark above its curve (an S from the clip's foot
                // up to its level: the volume line for sound, the header's foot for pictures)
                // (each fade's curve ends on the volume line where it ends, or under the header)
                let line_at = |ms: u64| clip_keys::level_y(c.volume_at((c.start_ms + ms).min(c.end_ms().saturating_sub(1))), CLIP_HEAD, body_h);
                let (level_in, level_out) = if is_audio { (line_at(c.fade_in_ms), line_at(c.len_ms().saturating_sub(c.fade_out_ms))) } else { (CLIP_HEAD, CLIP_HEAD) };
                if fin > 0.5 || fout > 0.5 {
                    extras.push(
                        canvas(
                            |_, _, _| {},
                            move |b, _, window, _| {
                                let (x0, foot) = (b.origin.x, b.origin.y + b.size.height);
                                // from `start` at the foot to `end` at the level (end < start: a fade out)
                                let fade = |window: &mut Window, start: Pixels, end: Pixels, level: f32| {
                                    let top = b.origin.y + px(level);
                                    let (c1, c2) = (point(start + (end - start) * 0.45, foot), point(start + (end - start) * 0.55, top));
                                    let mut shade = PathBuilder::fill();
                                    shade.move_to(point(start, foot));
                                    shade.cubic_bezier_to(point(end, top), c1, c2);
                                    shade.line_to(point(start, top));
                                    shade.close();
                                    if let Ok(path) = shade.build() {
                                        window.paint_path(path, rgba(0x000000B8));
                                    }
                                };
                                if fin > 0.5 {
                                    fade(window, x0, x0 + px(fin), level_in);
                                }
                                if fout > 0.5 {
                                    let end = x0 + b.size.width;
                                    fade(window, end, end - px(fout), level_out);
                                }
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .into_any_element(),
                    );
                }
                // a sound clip's volume envelope: its line, and on the picked clip its dots and
                // bend handles
                if is_audio && !broken && arriving.is_none() {
                    extras.push(clip_keys::envelope_canvas(clip_keys::envelope(c, width, pps, CLIP_HEAD, body_h, (-left, self.shown_w() - left)), selected && !locked, colour));
                }
                // the edges trim (with the select tool, on tracks that aren't locked); in a clip that is all
                // edge, the clip has their cursor itself
                let narrow = width <= UNSEEN_W;
                let trims = !locked && self.tool == tools::Tool::Select;
                if trims && !narrow {
                    for left_edge in [true, false] {
                        extras.push(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .when(left_edge, |d| d.left_0())
                                .when(!left_edge, |d| d.right_0())
                                .w(px(EDGE))
                                .cursor(CursorStyle::ResizeLeftRight)
                                .into_any_element(),
                        );
                    }
                }
                lane = lane.child(
                    div()
                        .id(SharedString::from(format!("ed-clip-{}", c.id)))
                        .absolute()
                        .top(px(3.))
                        .h(px(base_h - 6.0))
                        .left(px(left))
                        .w(px(width))
                        .rounded(px(5.))
                        .bg(colour)
                        .border_2()
                        .border_color(if selected { tok::playhead() } else if broken { tok::error() } else { tok::bg_app() })
                        .overflow_hidden()
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFF))
                        // the tool's cursor over clips too
                        .map(|d| match self.tool {
                            tools::Tool::Split => d.cursor(CursorStyle::ResizeColumn),
                            tools::Tool::Leftward => d.cursor(CursorStyle::ResizeLeft),
                            tools::Tool::Rightward => d.cursor(CursorStyle::ResizeRight),
                            tools::Tool::Ripple | tools::Tool::Roll => d.cursor(CursorStyle::ResizeLeftRight),
                            tools::Tool::Slip | tools::Tool::Slide => d.cursor(CursorStyle::ResizeLeftRight),
                            tools::Tool::Select if narrow && trims => d.cursor(CursorStyle::ResizeLeftRight),
                            tools::Tool::Select => d,
                        })
                        .children(broken.then(|| cant_read::hatch(tok::error().opacity(0.14), 12.)))
                        // under the header: the pictures or the waveform, and the ducking
                        .when(wave.is_some() || duck_line.is_some() || strip.is_some() || band.is_some(), |d| d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(px(CLIP_HEAD))
                                .h(px(body_h))
                                .children(wave)
                                .children(duck_line)
                                .children(strip)
                                .children(band),
                        ))
                        // the header: a bar across the whole clip, a shade lighter than it
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(CLIP_HEAD))
                                .px_1p5()
                                // its track's colour when the track has one; else its kind's, lighter
                                .bg(match track.colour {
                                    Some(c) => rgb(c).into(),
                                    None => ui::motion::mix_color(colour, rgb(0xFFFFFF).into(), 0.12),
                                })
                                .flex()
                                .items_center()
                                .gap_2()
                                .whitespace_nowrap()
                                // (nothing in it can be seen in a clip this narrow: not made, for hundreds of
                                // them zoomed out)
                                .when(!narrow, |d| d
                                .when(broken, |d| d.items_center().child(ui::icon("triangle-alert").flex_none().size(px(12.)).text_color(tok::error())))
                                .when(linked, |d| d.child(ui::icon("link").flex_none().size(px(10.)).text_color(rgba(0xFFFFFFD0)))
                                // a composition: its lint pill, the chevron opening its lanes, `code`
                                .when(comp_start.is_some(), |d| d.items_center().gap_1())
                                .children(comp_start.into_iter().flatten())
                                // a scene: how it's laid out
                                .children(self.scene_glyph(c, 16.0))
                                // (a short scene: its layout alone, not a letter of its name)
                                .when(!c.is_scene() || width >= 56.0, |d| d.child(div().min_w_0().truncate().child(title)))
                                .children(summary.as_ref().filter(|(names, _)| !names.is_empty()).map(|(names, _)| div().flex_none().ml(px(-4.)).opacity(0.7).child(format!("· {names}"))))
                                .children(changed)
                                .when_some(slip, |d, ms| {
                                    d.child(
                                        div()
                                            .px_1()
                                            .rounded(px(3.))
                                            .bg(rgb(0xDC2626))
                                            .text_color(rgb(0xFFFFFF))
                                            .child(format!("{}{:.2}s", if ms > 0 { "+" } else { "−" }, ms.unsigned_abs() as f32 / 1000.0)),
                                    )
                                })
                                .when((c.speed - 1.0).abs() > 0.01, |d| d.child(div().opacity(0.8).child(format!("{}×", c.speed))))
                                // (a video whose sound is apart is muted as a matter of course)
                                .when(c.muted && !(linked && track.kind == TrackKind::Video), |d| d.child(ui::icon("volume-x").size(px(11.))))
                                // a composition's bake pending, at the strip's right
                                .children(comp_end)
                                // at the header's right: how many keys, its fades and voice clean-up
                                .child(div().flex_1())
                                .children(summary.map(|(_, n)| div().flex_none().text_size(px(10.5)).opacity(0.85).child(format!("◆ {n}"))))
                                .when(c.fade_in_ms > 0 || c.fade_out_ms > 0, |d| d.child(ui::icon("audio-waveform").flex_none().size(px(10.)).text_color(rgba(0xFFFFFFA0))))
                                .when(c.voice.is_some(), |d| d.child(ui::icon("mic-vocal").flex_none().size(px(10.)).text_color(rgba(0xFFFFFFA0)))))),
                        )
                        .when(!diamonds.is_empty(), |d| d.child(clip_keys::diamonds(diamonds, CLIP_HEAD + body_h / 2.0, selected)))
                        .children(extras)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.picked_transition = None;
                                let was = this.selected == Some(cid);
                                // a scene, double-clicked: opened
                                if ev.click_count == 2
                                    && this.tool == tools::Tool::Select
                                    && this.seq().and_then(|s| s.clip(cid)).is_some_and(|c| c.is_scene())
                                {
                                    this.drag = None;
                                    this.drag_before = None;
                                    this.open_scene(cid, None, cx);
                                    return;
                                }
                                // the split tool, or picking a side
                                if let Some(t) = this.time_at(ev.position.x)
                                    && this.tool_click(Some(cid), t, cx)
                                {
                                    return;
                                }
                                // ⌥-click a composition clip: its inner lanes open or close
                                if ev.modifiers.alt && this.seq().and_then(|s| s.clip(cid)).and_then(|c| this.medium(c.media)).is_some_and(|m| m.kind == MediaKind::Composition) {
                                    this.pick_only(Some(cid));
                                    this.toggle_inner(cid, cx);
                                    return;
                                }
                                // ⌘: add or studio_take away; ⇧: the range from the last picked
                                if ev.modifiers.platform || ev.modifiers.control || ev.modifiers.shift {
                                    this.pick_click(cid, ev.modifiers.shift, cx);
                                    return;
                                }
                                // a clip of several picked keeps them (they move together); with
                                // linkage, the clips linked with it come along. ⌥ (or linkage
                                // off): only it, its linked clips left where they are
                                this.drag_alone = ev.modifiers.alt;
                                this.pick_for_drag(cid, ev.modifiers.alt);
                                this.selected = Some(cid);
                                if locked {
                                    cx.notify();
                                    return;
                                }
                                let Some(t) = this.time_at(ev.position.x) else { return };
                                let Some(b) = *this.timeline_bounds.borrow() else { return };
                                let x = f32::from(ev.position.x - b.origin.x) - HEADER_W;
                                let left = this.x_of(start);
                                let width = this.seq().and_then(|s| s.clip(cid)).map_or(0.0, |c| c.len_ms() as f32 / 1000.0 * this.pps());
                                // the selected clip's fade handles (top corners) and volume line
                                let top = this.track_top(ti).map_or(0.0, |y| f32::from(ev.position.y) - y - 5.0);
                                let Some(clip) = this.seq().and_then(|s| s.clip(cid)).cloned() else { return };
                                let pps = this.pps();
                                let local = x - left;
                                // (inside the clip's 2 px edge, where its keys are drawn)
                                let inside = local - 2.0;
                                let line_at = |ms: f32| clip_keys::level_y(clip.volume_at((clip.start_ms + ms.max(0.0) as u64).min(clip.end_ms().saturating_sub(1))), CLIP_HEAD, body_h);
                                let line_y = line_at(inside / pps * 1000.0);
                                let vol = clip.volume_at(this.playhead.clamp(clip.start_ms, clip.end_ms().saturating_sub(1)));
                                let near_line = is_audio && (top - line_y).abs() < 5.0;
                                let tool = this.tool;
                                let edge = local < EDGE || width - local < EDGE;
                                // keys: a picture's diamonds, a sound's envelope (editor/clip_keys)
                                if tool == tools::Tool::Select && !edge {
                                    let reach = clip_keys::KEY_REACH;
                                    if !is_audio {
                                        let mid = CLIP_HEAD + body_h / 2.0;
                                        let hit = clip.key_times().into_iter().find(|&k| (k as f32 / 1000.0 * pps - inside).abs() < reach && (top - mid).abs() < reach + 2.0);
                                        if let Some(k) = hit {
                                            this.pick_key(cid, k, ev.modifiers.shift, cx);
                                            this.key_drag_from = Some(clip.clone());
                                            this.begin_drag(Drag::PickedKeys { clip: cid, x: f32::from(ev.position.x) });
                                            return;
                                        }
                                    } else if was {
                                        let env = clip_keys::envelope(&clip, width, pps, CLIP_HEAD, body_h, (0.0, 0.0));
                                        if let Some(i) = env.dots.iter().position(|(dx, dy)| (dx - inside).abs() < reach && (dy - top).abs() < reach) {
                                            if ev.click_count >= 2 {
                                                this.remove_volume_key(cid, i, cx);
                                            } else {
                                                let k = clip.volume_keys[i];
                                                this.begin_drag(Drag::VolumeKey { clip: cid, index: i, x: f32::from(ev.position.x), y: f32::from(ev.position.y), at: k.at_ms, from: k.volume, half: body_h / 2.0 });
                                            }
                                            cx.notify();
                                            return;
                                        }
                                        if let Some((i, _, _)) = env.handles.iter().find(|(_, hx, hy)| (hx - inside).abs() < reach && (hy - top).abs() < reach) {
                                            let i = *i;
                                            if ev.click_count >= 2 {
                                                this.straighten(cid, i, cx);
                                            } else {
                                                let (a, b) = (clip.volume_keys[i], clip.volume_keys[i + 1]);
                                                this.begin_drag(Drag::Bend { clip: cid, index: i, y: f32::from(ev.position.y), from: a.bend, rising: b.volume > a.volume });
                                            }
                                            cx.notify();
                                            return;
                                        }
                                        if ev.click_count >= 2 && near_line {
                                            this.add_volume_key(cid, (inside.max(0.0) / pps * 1000.0) as u64, cx);
                                            return;
                                        }
                                    }
                                }
                                // a press anywhere else on a clip lets its picked keys go
                                this.key_pick = None;
                                // the cut before it: the clip that ends where it starts
                                let before_it = this.seq().and_then(|s| s.tracks.get(ti)).and_then(|tr| tr.clips.iter().find(|x| x.id != cid && x.end_ms().abs_diff(start) <= 2)).map(|x| x.id);
                                let d = if tool == tools::Tool::Ripple && edge {
                                    Drag::Ripple { clip: cid, start: local < EDGE }
                                } else if tool == tools::Tool::Roll && edge {
                                    match (local < EDGE, before_it) {
                                        (true, Some(prev)) => Drag::Roll { left: prev },
                                        (true, None) => Drag::TrimStart(cid),
                                        (false, _) => Drag::Roll { left: cid },
                                    }
                                } else if tool == tools::Tool::Slip && !edge {
                                    Drag::Slip { clip: cid, grab_ms: t as i64 }
                                } else if tool == tools::Tool::Slide && !edge {
                                    Drag::Slide { clip: cid, grab_ms: t as i64 }
                                } else if local < EDGE {
                                    Drag::TrimStart(cid)
                                } else if width - local < EDGE {
                                    Drag::TrimEnd(cid)
                                } else if was && near_line {
                                    Drag::Volume { clip: cid, y: f32::from(ev.position.y), from: vol }
                                } else {
                                    Drag::Move { clip: cid, grab_ms: t as i64 - start as i64 }
                                };
                                this.begin_drag(d);
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.menu_pick(cid, cx)))
                        // a look dragged from the media panel goes on it
                        .when(track.kind == TrackKind::Video, |d| {
                            d.drag_over::<grids::DraggedLook>(|s, _, _, _| s.border_color(tok::accent_primary()))
                                .on_drop(cx.listener(move |this, l: &grids::DraggedLook, _, cx| {
                                    if this.transition_drop(ti, l.look, cx) {
                                        return;
                                    }
                                    this.pick_only(Some(cid));
                                    this.apply_look(l.look, vec![cid], cx)
                                }))
                        })
                        .context_menu({
                            let ed = ed.clone();
                            move |m, _, cx| menus::clip_menu(m, &ed, cx)
                        }),
                );
            }
            let lane = lane.children(badges).children(self.inner_lanes(ti, track, base_h, h, cx)).children(self.edit_ghost(ti));
            // a transition held over it: its shape at the nearest cut, or where it can go
            let lane = lane
                .children({
                    let (top, height) = Self::transition_body(base_h);
                    self.transition_ghost(ti, top, height)
                })
                .when(track.kind == TrackKind::Video && !track.captions, |d| {
                    d.on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<grids::DraggedLook>, _, cx| {
                        if !matches!(ev.drag(cx).look, grids::Look::Transition(Some(_))) {
                            return;
                        }
                        if ev.bounds.contains(&ev.event.position) {
                            this.trans_held.set(true);
                            this.transition_drag_over(ti, f32::from(ev.event.position.x - ev.bounds.origin.x), cx);
                        } else if this.trans_ghost.get().is_some_and(|g| match g {
                            trans_ui::TransGhost::AtCut { track, .. } | trans_ui::TransGhost::Away { track, .. } => track == ti,
                        }) {
                            this.trans_ghost.set(None);
                            cx.notify();
                        }
                    }))
                    .on_drop(cx.listener(move |this, l: &grids::DraggedLook, _, cx| {
                        this.transition_drop(ti, l.look, cx);
                    }))
                });
            let lane_labels = self.lane_labels(track, base_h, h);
            rows = rows.child(
                div()
                    .relative()
                    .top(px(shift))
                    .when(lifted, |d| d.opacity(0.0))
                    .flex()
                    .h(px(h))
                    .border_b_1()
                    .border_color(tok::border())
                    .when(track.kind == TrackKind::Audio, |d| d.bg(tok::bg_panel()))
                    .child(div().relative().flex_none().w(px(HEADER_W)).h_full().border_r_1().border_color(tok::border()).child(header).children(lane_labels))
                    .child(lane)
                    // its bottom edge, under the header: dragged to make it taller or shorter
                    .child(
                        div()
                            .id(("ed-track-h", ti))
                            .absolute()
                            .left_0()
                            .bottom(px(-3.))
                            .w(px(HEADER_W))
                            .h(px(6.))
                            .cursor(CursorStyle::ResizeRow)
                            .hover(|d| d.bg(rgba(0x60A5FA80)))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.begin_drag(Drag::TrackHeight { track: ti, y: f32::from(ev.position.y), from: h });
                                cx.notify();
                            })),
                    ),
            );
        }
        // inside a scene: the recording's sound under it
        let rows = rows.children(self.scene_sound());
        // empty room under the last track, to start a box in
        let rows = rows.child(div().h(px(SPARE_H)).flex_none());
        // (drawn on while tracks make room, or inner lanes open or close)
        let rows = rows
            .children(move_layout.map(|l| self.track_move_overlay(&l)).unwrap_or_default())
            .child(ui::motion::ticking(shifting || self.lanes_moving()));
        let scroll_y = self.scroll_y();
        div().relative().size_full().overflow_hidden().child(rows.absolute().left_0().right_0().top(px(-scroll_y))).into_any_element()
    }

    fn timeline(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = cx.entity().downgrade();
        let pps = self.pps();
        let bounds = self.timeline_bounds.clone();
        let Some(seq) = self.seq() else {
            return div().h(px(200.)).flex().items_center().justify_center().text_color(tok::text_tertiary()).child("Make a project to start editing.").into_any_element();
        };
        // the ruler: a label every ~90 px
        let step_s = [0.5f32, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0].into_iter().find(|s| s * pps >= 90.0).unwrap_or(600.0);
        let mut ruler = div().relative().h(px(RULER_H)).flex_1().overflow_hidden();
        let first = (self.scroll_ms / 1000.0 / step_s).floor() as i64;
        let from = self.clock_from();
        for k in first..first + 60 {
            // (inside a scene, at the show's own whole times)
            let shown = ((k as f64 * step_s as f64 * 1000.0) as i64 + from).div_euclid((step_s * 1000.0) as i64) * (step_s * 1000.0) as i64;
            let Ok(own) = u64::try_from(shown - from) else { continue };
            let x = self.x_of(own);
            if x > 4000.0 {
                break;
            }
            ruler = ruler.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top_0()
                    .h_full()
                    .border_l_1()
                    .border_color(tok::border())
                    .pl_1()
                    .whitespace_nowrap()
                    .text_size(px(10.))
                    .text_color(tok::text_tertiary())
                    // (between whole seconds, the line alone)
                    .children((shown % 1000 == 0).then(|| short(shown.max(0) as u64))),
            );
        }
        // a transition held over a lane and let go somewhere else: its preview goes
        if self.trans_held.get() && !cx.has_active_drag() {
            self.trans_held.set(false);
            self.trans_ghost.set(None);
        }
        // the lanes, in order: Zoom, Keys (a take shows its keys), Layouts, Pointer; in one tray
        let lanes: Vec<Div> =
            [self.zoom_lane(cx), self.keys_lane(cx), self.layout_lane(cx), self.pointer_lane(cx)].into_iter().flatten().collect();
        let tray = self.lanes_tray(lanes, cx);
        let head = HEADER_W + self.x_of(self.playhead);
        // markers on the ruler; the moment under the pointer (preview axis)
        // (each in its colour, a stretch shaded to its end)
        let marks: Vec<AnyElement> = seq
            .markers
            .iter()
            .enumerate()
            .map(|(n, m)| (n, m, HEADER_W + self.x_of(m.at_ms), m.len_ms as f32 / 1000.0 * self.pps()))
            .filter(|(_, _, x, _)| *x >= HEADER_W)
            .map(|(n, m, x, len)| self.ruler_flag(n, m, x, len, cx))
            .collect();
        let hover = self.hover.filter(|_| self.axis).map(|t| HEADER_W + self.x_of(t));
        let dragging_cursor = match self.drag {
            Some(Drag::TrimStart(_) | Drag::TrimEnd(_) | Drag::TransitionEdge { .. } | Drag::Ripple { .. } | Drag::Roll { .. } | Drag::Slip { .. } | Drag::Slide { .. }) => Some(CursorStyle::ResizeLeftRight),
            Some(Drag::Volume { .. }) => Some(CursorStyle::ResizeUpDown),
            Some(Drag::TrackHeight { .. }) => Some(CursorStyle::ResizeRow),
            Some(Drag::TrackMove { .. }) => Some(CursorStyle::ClosedHand),
            Some(Drag::Move { .. } | Drag::Zoom { part: zooms::ZoomPart::Body { .. }, .. }) => Some(CursorStyle::ClosedHand),
            Some(Drag::Zoom { .. }) => Some(CursorStyle::ResizeLeftRight),
            Some(Drag::Layout { part: layouts::LayoutPart::Body { .. }, .. }) => Some(CursorStyle::ClosedHand),
            Some(Drag::Layout { .. }) => Some(CursorStyle::ResizeLeftRight),
            _ => None,
        };
        div()
            .id("ed-timeline")
            .when_some(dragging_cursor, |d, c| d.cursor(c))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(180.))
            .overflow_hidden()
            .bg(tok::bg_app())
            .child(canvas(move |b, _, _| *bounds.borrow_mut() = Some(b), |_, _, _, _| {}).absolute().size_full())
            .child(
                div()
                    .flex()
                    .h(px(RULER_H))
                    .border_b_1()
                    .border_color(tok::border())
                    .child(
                        div()
                            .w(px(HEADER_W))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .border_r_1()
                            .border_color(tok::border())
                            .font_family(crate::ui::MONO)
                            .text_size(px(11.))
                            .text_color(tok::text())
                            .child(self.tc(self.playhead)),
                    )
                    .child(ruler),
            )
            // the lanes tray, under the ruler: its bar, then the lanes it holds (editor/lanes_tray)
            .children(tray)
            // the tracks, scrolled up and down under the ruler and the zoom track
            .child(div().relative().flex_1().min_h_0().overflow_hidden().child(self.timeline_rows(cx)))
            .children(self.scene_ends())
            // in and out: the range between them shaded on the ruler, a bracket at each
            .children(self.marks_overlay())
            .children(marks)
            // while dragging and snapped: a guide down the timeline at the snap point, and what it is
            .when_some(self.snap_hit.borrow().clone().filter(|_| self.drag.is_some()), |d, (at, what)| {
                let x = HEADER_W + self.x_of(at);
                d.child(div().absolute().top_0().bottom_0().left(px(x)).w(px(1.)).bg(tok::canvas_guide())).child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px(x + 4.0))
                        .px_1p5()
                        .h(px(16.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .bg(tok::canvas_guide())
                        .text_size(px(10.))
                        .text_color(rgb(0x1A1A1A))
                        .child(what),
                )
            })
            .when_some(hover.filter(|x| *x >= HEADER_W), |d, x| d.child(div().absolute().top_0().bottom_0().left(px(x)).w(px(1.)).bg(tok::playhead_hover())))
            .when(head >= HEADER_W, |d| d.child(div().absolute().top_0().bottom_0().left(px(head)).w(px(2.)).bg(tok::playhead())))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.hover_at(None, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, _| this.menu_at = this.time_at(ev.position.x)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    let Some(t) = this.time_at(ev.position.x) else { return };
                    let on_ruler = this.timeline_bounds.borrow().is_some_and(|b| f32::from(ev.position.y - b.origin.y) < RULER_H);
                    this.seek(t.min(this.seq().map_or(0, |s| s.duration_ms())), cx);
                    if on_ruler {
                        this.begin_drag(Drag::Scrub);
                    } else if !this.tool_click(None, t, cx) {
                        // the tracks' empty space: a box to pick clips with (⌘ or ⇧ adds)
                        let m = ev.modifiers;
                        this.begin_marquee(ev.position, m.platform || m.control || m.shift);
                        // drawn again, so the box follows the pointer from the next move
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                // an inner clip of a composition being dragged (editor/lanes)
                if this.comp.inner.is_some() {
                    this.inner_drag_to(ev.position, cx);
                } else if this.drag.is_some() {
                    // ⌘ held: no snapping for this drag
                    this.snap_off = ev.modifiers.platform;
                    this.drag_to(ev.position, cx);
                } else if this.marquee.is_none() {
                    let inside = this.timeline_bounds.borrow().is_some_and(|b| b.contains(&ev.position) && f32::from(ev.position.x - b.origin.x) > HEADER_W);
                    this.hover_at(inside.then_some(ev.position.x), cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.inner_drag_end(cx) {
                    return;
                }
                this.end_marquee(cx);
                this.drag_end(cx)
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.inner_drag_end(cx) {
                    return;
                }
                this.end_marquee(cx);
                this.drag_end(cx)
            }))
            // the tracks' heights easing while inner lanes open or close
            .child(ui::motion::ticking(self.lanes_moving()))
            .children(self.marquee_overlay())
            // its scrollbars: through the tracks at the right edge, along time at the bottom
            .child(ui::scrollbar::scroll_bar_for("ed-timeline", TimelineScroll(ed.clone()), false))
            .child(ui::scrollbar::scroll_bar_for("ed-timeline", TimelineScroll(ed.clone()), true))
            // while a box is dragged, the pointer is followed anywhere in the window (past the
            // timeline's edge, the tracks scroll on)
            .when(self.marquee.is_some(), |d| {
                let ed = ed.clone();
                d.child(
                    canvas(
                        |_, _, _| {},
                        move |_, _, window, _| {
                            let ed = ed.clone();
                            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble {
                                    let _ = ed.update(cx, |this, cx| this.marquee_to(ev.position, cx));
                                }
                            });
                        },
                    )
                    .absolute()
                    .size_0(),
                )
            })
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let d = ev.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                if ev.modifiers.platform || ev.modifiers.control {
                    // ⌘/Ctrl + scroll zooms around the pointer
                    this.zoom_timeline((-dy * 0.01).exp().clamp(0.5, 2.0), ev.position.x);
                } else {
                    // sideways goes along time, up and down through the tracks (a wheel with ⇧: along time)
                    let (dx, dy) = if ev.modifiers.shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
                    this.scroll_ms = (this.scroll_ms - dx / this.pps() * 1000.0).max(0.0);
                    this.scroll_y = (this.scroll_y() - dy).max(0.0);
                }
                cx.emit(Tick::Timeline);
            }))
            // a pinch zooms around its centre
            .on_pinch(cx.listener(|this, ev: &PinchEvent, _, cx| {
                this.zoom_timeline((1.0 + ev.delta).clamp(0.5, 2.0), ev.position.x);
                cx.emit(Tick::Timeline);
            }))
            .children(self.ghost_overlay())
            .on_drag_move(cx.listener(|this, ev: &DragMoveEvent<DraggedMedia>, _, cx| {
                let drag = ev.drag(cx).clone();
                this.drag_over(&drag, ev.event.position, ev.bounds.contains(&ev.event.position), cx);
            }))
            .on_drop(cx.listener(|this, m: &DraggedMedia, w, cx| {
                this.ghost = None;
                this.drag_hidden.set(false);
                let pos = w.mouse_position();
                let t = this.time_at(pos.x).map(|t| this.snap(t as i64, None));
                let track = this.track_at(pos.y);
                this.add(m.source.clone(), t, track, cx);
            }))
            // files and folders from Finder: a composition's folder, an .html file, media (read
            // off the window's thread) at the time they're dropped
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(tok::bg_raised()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, w, cx| {
                let pos = w.mouse_position();
                let t = this.time_at(pos.x).map(|t| this.snap(t as i64, None)).unwrap_or(this.playhead);
                if this.project.is_none() {
                    this.new_project("Untitled", cx);
                }
                let (paths, tx) = (paths.paths().to_vec(), this.tx.clone());
                std::thread::spawn(move || Self::read_files(paths, Put::At(t), tx));
            }))
            .context_menu(move |m, _, cx| menus::blank_menu(m, &ed, cx))
            .into_any_element()
    }
}

impl EditSession {
    /// A Library item's thumbnail, if it's there (as found when the Library was read).
    fn library_thumb(&self, item: &Item) -> Option<PathBuf> {
        match self.library_thumbs.get(&item.id) {
            Some(t) => t.clone(),
            None => crate::take_stills::shown(self.workspace.as_deref()?, item),
        }
    }

    /// The media panel lists the workspace's Library as it is now.
    fn read_library(&mut self, cx: &mut Context<Self>) {
        let v = self.studio.read(cx).library_version;
        if self.library_seen == Some(v) {
            return;
        }
        self.library_seen = Some(v);
        let Some(ws) = self.workspace.clone() else {
            self.library = Vec::new();
            return;
        };
        // read off the window's thread; the list shown meanwhile is the last one
        // (with the thumbnails that are there)
        let read = cx.background_executor().spawn({
            let ws = ws.clone();
            async move {
                let items = Index::load(&ws).newest_first().into_iter().cloned().collect::<Vec<Item>>();
                let thumbs = items.iter().map(|i| (i.id, crate::take_stills::shown(&ws, i))).collect();
                (items, thumbs)
            }
        });
        cx.spawn(async move |this, cx| {
            let (items, thumbs) = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.library_seen == Some(v) && this.workspace.as_ref() == Some(&ws) {
                    this.library = items;
                    this.library_thumbs = thumbs;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// The timeline's scrolling, for its scrollbars: up and down through the tracks (under the
/// ruler and the zoom track), and along time (the lanes, right of the track headers).
#[derive(Clone)]
struct TimelineScroll(WeakEntity<EditSession>);

impl ui::scrollbar::ScrollSource for TimelineScroll {
    fn bounds(&self, cx: &App) -> Bounds<Pixels> {
        let rect = self.0.upgrade().and_then(|e| e.read(cx).lanes_rect());
        rect.map_or_else(Bounds::default, |(l, t, r, b)| Bounds::new(point(px(l), px(t)), size(px(r - l), px(b - t))))
    }

    fn max_offset(&self, cx: &App) -> Point<Pixels> {
        self.0.upgrade().map_or_else(Point::default, |e| {
            let e = e.read(cx);
            point(px(e.max_scroll_x()), px(e.max_scroll_y()))
        })
    }

    fn offset(&self, cx: &App) -> Point<Pixels> {
        self.0.upgrade().map_or_else(Point::default, |e| {
            let e = e.read(cx);
            point(px(-e.scroll_ms / 1000.0 * e.pps()), px(-e.scroll_y()))
        })
    }

    fn set_offset(&self, offset: Point<Pixels>, cx: &mut App) {
        if let Some(e) = self.0.upgrade() {
            e.update(cx, |this, cx| {
                this.scroll_ms = (-f32::from(offset.x) / this.pps() * 1000.0).max(0.0);
                this.scroll_y = (-f32::from(offset.y)).clamp(0.0, this.max_scroll_y());
                cx.emit(Tick::Timeline);
            });
        }
    }
}

/// A frame rate as people write it: "30", "29.97", "23.976".
pub(crate) fn fps_label(fps: f64) -> String {
    let s = format!("{fps:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests;
