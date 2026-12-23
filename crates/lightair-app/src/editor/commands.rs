//! The Editor's commands (docs/plans/editor-parity.md, phase B): one table of what the Editor
//! can do from a key, a menu or the command palette, each with a name, the menu it's in and its
//! keys. The keys are the person's own where they changed them (Settings › Shortcuts, Editor;
//! kept in the preferences as `editor_keys`), else the table's.

use gpui_kit::*;

use super::{EditSession, tools::Tool};

/// The app menu a command is listed in while the Editor shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Menu {
    Clip,
    Timeline,
    Playback,
    Media,
}

impl Menu {
    pub const ALL: [Menu; 4] = [Menu::Clip, Menu::Timeline, Menu::Playback, Menu::Media];

    pub fn title(self) -> &'static str {
        match self {
            Menu::Clip => "Clip",
            Menu::Timeline => "Timeline",
            Menu::Playback => "Playback",
            Menu::Media => "Media",
        }
    }
}

/// What the Editor can be told to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    Split,
    DeleteLeft,
    DeleteRight,
    Freeze,
    Reverse,
    Mirror,
    Rotate,
    SelectTool,
    SplitTool,
    LeftwardTool,
    RightwardTool,
    RippleTool,
    RollTool,
    SlipTool,
    SlideTool,
    Marker,
    MarkerOther,
    MarkIn,
    MarkOut,
    GoToIn,
    GoToOut,
    ClearMarks,
    Insert,
    Overwrite,
    Lift,
    Extract,
    RippleDelete,
    MatchFrame,
    Snapping,
    Magnet,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    Deselect,
    Play,
    ShuttleBack,
    ShuttleStop,
    ShuttleForward,
    FrameBack,
    FrameForward,
    SecondBack,
    SecondForward,
    PreviousCut,
    NextCut,
    Start,
    End,
    VoiceOver,
    Export,
    Dub,
    ExportStill,
    ImportCaptions,
    MakeCompound,
    CloseCompound,
    AdjustmentLayer,
    MakeMulticam,
    DetectScenes,
    TrackMotion,
    DuplicateCanvas,
    AddComposition,
    AddBlock,
    SaveTemplate,
    BakeCompositions,
    ShowInnerClips,
    LanesTray,
    CopyEffects,
    PasteEffects,
    Angle1,
    Angle2,
    Angle3,
    Angle4,
    Angle5,
    Angle6,
    Angle7,
    Angle8,
    Angle9,
    RateClear,
    RejectMedia,
    Proxies,
    CollectFiles,
    Versions,
}

/// Each command: its id (kept with its keys in the preferences), name, menu and default keys
/// (GPUI's notation, "cmd-b"; "" for none).
pub const COMMANDS: &[(Cmd, &str, &str, Menu, &str)] = &[
    (Cmd::Split, "split", "Split at the Playhead", Menu::Clip, "cmd-b"),
    (Cmd::DeleteLeft, "delete-left", "Delete Left of the Playhead", Menu::Clip, "q"),
    (Cmd::DeleteRight, "delete-right", "Delete Right of the Playhead", Menu::Clip, "w"),
    (Cmd::Freeze, "freeze", "Freeze Frame", Menu::Clip, ""),
    (Cmd::Reverse, "reverse", "Reverse", Menu::Clip, ""),
    (Cmd::Mirror, "mirror", "Mirror", Menu::Clip, ""),
    (Cmd::Rotate, "rotate", "Rotate 90°", Menu::Clip, ""),
    (Cmd::SelectTool, "tool-select", "Select Tool", Menu::Timeline, "a"),
    (Cmd::SplitTool, "tool-split", "Split Tool", Menu::Timeline, "b"),
    (Cmd::LeftwardTool, "tool-leftward", "Select Leftward Tool", Menu::Timeline, "["),
    (Cmd::RightwardTool, "tool-rightward", "Select Rightward Tool", Menu::Timeline, "]"),
    (Cmd::RippleTool, "tool-ripple", "Ripple Tool", Menu::Timeline, "r"),
    (Cmd::RollTool, "tool-roll", "Roll Tool", Menu::Timeline, "n"),
    (Cmd::SlipTool, "tool-slip", "Slip Tool", Menu::Timeline, "y"),
    (Cmd::SlideTool, "tool-slide", "Slide Tool", Menu::Timeline, "u"),
    (Cmd::Marker, "marker", "Marker at the Playhead", Menu::Timeline, "m"),
    (Cmd::MarkerOther, "marker-other", "Other Kind of Marker (a Clip's or the Timeline's)", Menu::Timeline, "shift-m"),
    (Cmd::MarkIn, "mark-in", "Mark In", Menu::Playback, "i"),
    (Cmd::MarkOut, "mark-out", "Mark Out", Menu::Playback, "o"),
    (Cmd::GoToIn, "go-to-in", "Go to In", Menu::Playback, "shift-i"),
    (Cmd::GoToOut, "go-to-out", "Go to Out", Menu::Playback, "shift-o"),
    (Cmd::ClearMarks, "clear-marks", "Clear In and Out", Menu::Playback, "alt-x"),
    (Cmd::Insert, "insert", "Insert from the Source", Menu::Clip, ","),
    (Cmd::Overwrite, "overwrite", "Overwrite from the Source", Menu::Clip, "."),
    (Cmd::Lift, "lift", "Lift (Leave the Gap)", Menu::Clip, ";"),
    (Cmd::Extract, "extract", "Extract (Close the Gap)", Menu::Clip, "'"),
    (Cmd::RippleDelete, "ripple-delete", "Ripple Delete", Menu::Clip, "shift-backspace"),
    (Cmd::MatchFrame, "match-frame", "Match Frame", Menu::Clip, "f"),
    (Cmd::Snapping, "snapping", "Snapping", Menu::Timeline, "s"),
    (Cmd::Magnet, "magnet", "Magnet", Menu::Timeline, ""),
    (Cmd::ZoomIn, "zoom-in", "Zoom In", Menu::Timeline, "cmd-="),
    (Cmd::ZoomOut, "zoom-out", "Zoom Out", Menu::Timeline, "cmd--"),
    (Cmd::ZoomFit, "zoom-fit", "Fit the Timeline", Menu::Timeline, "shift-0"),
    (Cmd::Deselect, "deselect", "Deselect", Menu::Timeline, "escape"),
    (Cmd::Play, "play", "Play or Pause", Menu::Playback, "space"),
    (Cmd::ShuttleBack, "shuttle-back", "Play Backwards (Faster Each Press)", Menu::Playback, "j"),
    (Cmd::ShuttleStop, "shuttle-stop", "Stop", Menu::Playback, "k"),
    (Cmd::ShuttleForward, "shuttle-forward", "Play Forwards (Faster Each Press)", Menu::Playback, "l"),
    (Cmd::FrameBack, "frame-back", "Back a Frame", Menu::Playback, "left"),
    (Cmd::FrameForward, "frame-forward", "Forward a Frame", Menu::Playback, "right"),
    (Cmd::SecondBack, "ten-back", "Back 10 Frames", Menu::Playback, "shift-left"),
    (Cmd::SecondForward, "ten-forward", "Forward 10 Frames", Menu::Playback, "shift-right"),
    (Cmd::PreviousCut, "previous-cut", "Previous Cut", Menu::Playback, "up"),
    (Cmd::NextCut, "next-cut", "Next Cut", Menu::Playback, "down"),
    (Cmd::Start, "start", "Go to the Start", Menu::Playback, "home"),
    (Cmd::End, "end", "Go to the End", Menu::Playback, "end"),
    (Cmd::VoiceOver, "voice-over", "Record a Voice-over", Menu::Playback, ""),
    (Cmd::Export, "export", "Export…", Menu::Clip, ""),
    (Cmd::Dub, "dub", "Dub…", Menu::Clip, ""),
    (Cmd::ExportStill, "export-still", "Export Still Frame…", Menu::Clip, "cmd-alt-s"),
    (Cmd::ImportCaptions, "import-captions", "Import Captions…", Menu::Clip, ""),
    (Cmd::MakeCompound, "make-compound", "Make Compound Clip", Menu::Clip, "alt-g"),
    (Cmd::CloseCompound, "close-compound", "Back Out of the Compound Clip", Menu::Clip, ""),
    (Cmd::AdjustmentLayer, "adjustment-layer", "Add Adjustment Layer", Menu::Clip, ""),
    (Cmd::MakeMulticam, "make-multicam", "Make Multicam Clip", Menu::Clip, ""),
    (Cmd::DetectScenes, "detect-scenes", "Detect Scenes…", Menu::Clip, ""),
    (Cmd::TrackMotion, "track-motion", "Track Motion…", Menu::Clip, ""),
    (Cmd::DuplicateCanvas, "duplicate-canvas", "Duplicate Canvas", Menu::Timeline, ""),
    (Cmd::AddComposition, "add-composition", "Add Composition…", Menu::Clip, ""),
    (Cmd::AddBlock, "add-block", "Add Block…", Menu::Clip, ""),
    (Cmd::BakeCompositions, "bake-compositions", "Bake Compositions", Menu::Clip, ""),
    (Cmd::SaveTemplate, "save-template", "Save as Template", Menu::Clip, ""),
    (Cmd::ShowInnerClips, "show-inner-clips", "Show Inner Clips", Menu::Timeline, ""),
    (Cmd::LanesTray, "lanes-tray", "Show or Hide the Lanes", Menu::Timeline, "alt-l"),
    (Cmd::CopyEffects, "copy-effects", "Copy Effects", Menu::Clip, "cmd-alt-c"),
    (Cmd::PasteEffects, "paste-effects", "Paste Effects", Menu::Clip, "cmd-alt-v"),
    (Cmd::Angle1, "angle-1", "Cut to Angle 1", Menu::Playback, "1"),
    (Cmd::Angle2, "angle-2", "Cut to Angle 2", Menu::Playback, "2"),
    (Cmd::Angle3, "angle-3", "Cut to Angle 3", Menu::Playback, "3"),
    (Cmd::Angle4, "angle-4", "Cut to Angle 4", Menu::Playback, "4"),
    (Cmd::Angle5, "angle-5", "Cut to Angle 5", Menu::Playback, "5"),
    (Cmd::Angle6, "angle-6", "Cut to Angle 6", Menu::Playback, "6"),
    (Cmd::Angle7, "angle-7", "Cut to Angle 7", Menu::Playback, "7"),
    (Cmd::Angle8, "angle-8", "Cut to Angle 8", Menu::Playback, "8"),
    (Cmd::Angle9, "angle-9", "Cut to Angle 9", Menu::Playback, "9"),
    (Cmd::Proxies, "proxies", "Proxies…", Menu::Media, ""),
    (Cmd::CollectFiles, "collect-files", "Collect Files…", Menu::Media, ""),
    (Cmd::Versions, "versions", "Versions…", Menu::Media, ""),
    (Cmd::RateClear, "rate-clear", "Clear the Rating", Menu::Media, "0"),
    (Cmd::RejectMedia, "reject-media", "Reject the Clip", Menu::Media, "x"),
];

fn entry(cmd: Cmd) -> &'static (Cmd, &'static str, &'static str, Menu, &'static str) {
    COMMANDS.iter().find(|c| c.0 == cmd).expect("every command is in the table")
}

impl Cmd {
    pub fn id(self) -> &'static str {
        entry(self).1
    }

    pub fn name(self) -> &'static str {
        entry(self).2
    }

    pub fn by_id(id: &str) -> Option<Cmd> {
        COMMANDS.iter().find(|c| c.1 == id).map(|c| c.0)
    }

    /// Its keys: the person's choice ("" when they took them off), else the table's.
    pub fn keys(self) -> String {
        chosen(|keys| keys.iter().find(|(id, _)| id == self.id()).map(|(_, k)| k.clone()))
            .unwrap_or_else(|| default_keys(self))
    }
}

/// The keys chosen in Settings (read from the preferences once, then kept here).
static CHOSEN: std::sync::Mutex<Option<Vec<(String, String)>>> = std::sync::Mutex::new(None);

fn chosen<R>(f: impl FnOnce(&[(String, String)]) -> R) -> R {
    let mut c = CHOSEN.lock().unwrap();
    let keys = c.get_or_insert_with(|| crate::prefs::load_from(&crate::prefs::path()).editor_keys);
    f(keys)
}

/// Settings changed the keys (they're saved there): used from now on.
pub fn set_chosen(keys: Vec<(String, String)>) {
    *CHOSEN.lock().unwrap() = Some(keys);
}

/// Keys chosen in Settings: (a command's id, its keys; "" for none).
pub type Chosen = Vec<(String, String)>;

/// `cmd`'s keys with `chosen` as the keys chosen in Settings (its own default where none was).
pub fn keys_in(cmd: Cmd, chosen: &[(String, String)]) -> String {
    chosen.iter().find(|(id, _)| id == cmd.id()).map(|(_, k)| k.clone()).unwrap_or_else(|| default_keys(cmd))
}

/// The keys chosen after `cmd` gets `keys` (`None`: its own default again). Keys can't do two
/// things: another command holding them gives them up (left with none). The new list, and the
/// command that gave its keys up, with the keys.
pub fn reassign(chosen: &[(String, String)], cmd: Cmd, keys: Option<String>) -> (Chosen, Option<(Cmd, String)>) {
    let mut list: Vec<(String, String)> = chosen.iter().filter(|(id, _)| id != cmd.id()).cloned().collect();
    // what it'll answer to: the keys given, or its default (restored)
    let wanted = keys.clone().unwrap_or_else(|| default_keys(cmd));
    let mut gave = None;
    if !wanted.is_empty()
        && let Some(other) = COMMANDS.iter().map(|c| c.0).find(|c| *c != cmd && keys_in(*c, &list) == wanted)
    {
        list.retain(|(id, _)| id != other.id());
        list.push((other.id().to_string(), String::new()));
        gave = Some((other, wanted));
    }
    if let Some(keys) = keys {
        list.push((cmd.id().to_string(), keys));
    }
    (list, gave)
}

/// The table's keys for `cmd`, as this platform writes them (Ctrl for ⌘ on Windows).
pub fn default_keys(cmd: Cmd) -> String {
    let keys = entry(cmd).4;
    if cfg!(target_os = "macos") { keys.to_string() } else { keys.replace("cmd-", "ctrl-") }
}

/// "cmd-shift-b" as this platform shows it: "⇧⌘B", "Ctrl+Shift+B".
pub fn display(keys: &str) -> String {
    if keys.is_empty() {
        return "—".into();
    }
    let Some(k) = parse(keys) else { return keys.to_string() };
    let key = match k.key.as_str() {
        "space" => "Space".to_string(),
        "left" => "←".into(),
        "right" => "→".into(),
        "up" => "↑".into(),
        "down" => "↓".into(),
        "escape" => "Esc".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "backspace" => "⌫".into(),
        "enter" => "↩".into(),
        "-" => "−".into(),
        other => other.to_uppercase(),
    };
    let m = &k.modifiers;
    if cfg!(target_os = "macos") {
        let mut out = String::new();
        for (on, sym) in [(m.control, "⌃"), (m.alt, "⌥"), (m.shift, "⇧"), (m.platform, "⌘")] {
            if on {
                out.push_str(sym);
            }
        }
        out + &key
    } else {
        let mut parts: Vec<&str> = Vec::new();
        for (on, name) in [(m.control, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift")] {
            if on {
                parts.push(name);
            }
        }
        parts.push(&key);
        parts.join("+")
    }
}

/// `display(keys)` kept for the life of the app (a palette hint is `'static`): each kept once.
pub fn display_static(keys: &str) -> &'static str {
    static KEPT: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let shown = display(keys);
    let mut kept = KEPT.lock().unwrap();
    match kept.iter().find(|k| **k == shown) {
        Some(k) => k,
        None => {
            let k: &'static str = Box::leak(shown.into_boxed_str());
            kept.push(k);
            k
        }
    }
}

/// The command `k` is the keys of, if any.
pub fn command_for(k: &Keystroke) -> Option<Cmd> {
    COMMANDS.iter().map(|c| c.0).find(|cmd| {
        let keys = cmd.keys();
        parse(&keys).is_some_and(|want| same(&want, k))
    })
}

/// Keys as stored ("cmd-shift-b", "cmd--"): their modifiers and key.
fn parse(keys: &str) -> Option<Parsed> {
    if keys.is_empty() {
        return None;
    }
    // (the key itself may be "-": "cmd--")
    let (mods, key) = match keys.strip_suffix("--") {
        Some(m) => (m, "-"),
        None => match keys.rsplit_once('-') {
            Some((m, k)) if !k.is_empty() => (m, k),
            _ => ("", keys),
        },
    };
    let mut p = Parsed { key: key.to_lowercase(), modifiers: Modifiers::default() };
    for m in mods.split('-').filter(|m| !m.is_empty()) {
        match m {
            "ctrl" => p.modifiers.control = true,
            "alt" => p.modifiers.alt = true,
            "shift" => p.modifiers.shift = true,
            "cmd" | "platform" => p.modifiers.platform = true,
            _ => return None,
        }
    }
    Some(p)
}

struct Parsed {
    key: String,
    modifiers: Modifiers,
}

/// The same keys, whatever the platform called them.
fn same(a: &Parsed, b: &Keystroke) -> bool {
    let (x, y) = (&a.modifiers, &b.modifiers);
    a.key.eq_ignore_ascii_case(&b.key)
        && x.control == y.control
        && x.alt == y.alt
        && x.shift == y.shift
        && x.platform == y.platform
}

/// A menu action per command (menus run actions), and what runs them.
macro_rules! menu_actions {
    ($($cmd:ident => $action:ident),* $(,)?) => {
        actions!(lightair_editor, [$($action),*]);

        /// The app menu's item for `cmd`.
        pub fn menu_item(cmd: Cmd) -> MenuItem {
            match cmd {
                $(Cmd::$cmd => MenuItem::action(cmd.name().to_string(), $action),)*
            }
        }

        /// The menu items run `run` with their command, whichever window is in front.
        pub fn bind(cx: &mut App, run: std::rc::Rc<dyn Fn(Cmd, &mut App)>) {
            $(
                {
                    let run = run.clone();
                    cx.on_action(move |_: &$action, cx| run(Cmd::$cmd, cx));
                }
            )*
        }
    };
}

menu_actions!(
    Split => EditorSplit,
    DeleteLeft => EditorDeleteLeft,
    DeleteRight => EditorDeleteRight,
    Freeze => EditorFreeze,
    Reverse => EditorReverse,
    Mirror => EditorMirror,
    Rotate => EditorRotate,
    SelectTool => EditorSelectTool,
    SplitTool => EditorSplitTool,
    LeftwardTool => EditorLeftwardTool,
    RightwardTool => EditorRightwardTool,
    RippleTool => EditorRippleTool,
    RollTool => EditorRollTool,
    SlipTool => EditorSlipTool,
    SlideTool => EditorSlideTool,
    Marker => EditorMarker,
    MarkerOther => EditorMarkerOther,
    MarkIn => EditorMarkIn,
    MarkOut => EditorMarkOut,
    GoToIn => EditorGoToIn,
    GoToOut => EditorGoToOut,
    ClearMarks => EditorClearMarks,
    Insert => EditorInsert,
    Overwrite => EditorOverwrite,
    Lift => EditorLift,
    Extract => EditorExtract,
    RippleDelete => EditorRippleDelete,
    MatchFrame => EditorMatchFrame,
    Snapping => EditorSnapping,
    Magnet => EditorMagnet,
    ZoomIn => EditorZoomIn,
    ZoomOut => EditorZoomOut,
    ZoomFit => EditorZoomFit,
    Deselect => EditorDeselect,
    Play => EditorPlay,
    ShuttleBack => EditorShuttleBack,
    ShuttleStop => EditorShuttleStop,
    ShuttleForward => EditorShuttleForward,
    FrameBack => EditorFrameBack,
    FrameForward => EditorFrameForward,
    SecondBack => EditorSecondBack,
    SecondForward => EditorSecondForward,
    PreviousCut => EditorPreviousCut,
    NextCut => EditorNextCut,
    Start => EditorStart,
    End => EditorEnd,
    VoiceOver => EditorVoiceOver,
    Export => EditorExport,
    Dub => EditorDub,
    ExportStill => EditorExportStill,
    ImportCaptions => EditorImportCaptions,
    MakeCompound => EditorMakeCompound,
    CloseCompound => EditorCloseCompound,
    AdjustmentLayer => EditorAdjustmentLayer,
    MakeMulticam => EditorMakeMulticam,
    DetectScenes => EditorDetectScenes,
    TrackMotion => EditorTrackMotion,
    DuplicateCanvas => EditorDuplicateCanvas,
    AddComposition => EditorAddComposition,
    AddBlock => EditorAddBlock,
    SaveTemplate => EditorSaveTemplate,
    BakeCompositions => EditorBakeCompositions,
    ShowInnerClips => EditorShowInnerClips,
    LanesTray => EditorLanesTray,
    CopyEffects => EditorCopyEffects,
    PasteEffects => EditorPasteEffects,
    Angle1 => EditorAngle1,
    Angle2 => EditorAngle2,
    Angle3 => EditorAngle3,
    Angle4 => EditorAngle4,
    Angle5 => EditorAngle5,
    Angle6 => EditorAngle6,
    Angle7 => EditorAngle7,
    Angle8 => EditorAngle8,
    Angle9 => EditorAngle9,
    RateClear => EditorRateClear,
    Proxies => EditorProxies,
    CollectFiles => EditorCollectFiles,
    Versions => EditorVersions,
    RejectMedia => EditorRejectMedia,
);

/// The Clip, Timeline and Playback menus' items (with a line between kinds).
pub fn menu_items(menu: Menu) -> Vec<MenuItem> {
    let mut items = Vec::new();
    let mut last: Option<&str> = None;
    for (cmd, _, _, m, _) in COMMANDS.iter().filter(|c| c.3 == menu) {
        // a line before the tools, the zooms, the moves and Export
        let kind = match cmd {
            Cmd::SelectTool
            | Cmd::SplitTool
            | Cmd::LeftwardTool
            | Cmd::RightwardTool
            | Cmd::RippleTool
            | Cmd::RollTool
            | Cmd::SlipTool
            | Cmd::SlideTool => "tools",
            Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomFit => "zoom",
            Cmd::ShuttleBack | Cmd::ShuttleStop | Cmd::ShuttleForward => "shuttle",
            Cmd::FrameBack
            | Cmd::FrameForward
            | Cmd::SecondBack
            | Cmd::SecondForward
            | Cmd::PreviousCut
            | Cmd::NextCut
            | Cmd::Start
            | Cmd::End => "moves",
            Cmd::Export | Cmd::Dub | Cmd::ExportStill | Cmd::ImportCaptions | Cmd::VoiceOver => "end",
            Cmd::MakeCompound | Cmd::CloseCompound | Cmd::MakeMulticam | Cmd::DetectScenes => "compound",
            Cmd::AdjustmentLayer | Cmd::TrackMotion => "layers",
            Cmd::AddComposition | Cmd::AddBlock | Cmd::BakeCompositions | Cmd::SaveTemplate => "compositions",
            Cmd::Angle1
            | Cmd::Angle2
            | Cmd::Angle3
            | Cmd::Angle4
            | Cmd::Angle5
            | Cmd::Angle6
            | Cmd::Angle7
            | Cmd::Angle8
            | Cmd::Angle9 => "angles",
            Cmd::MarkIn | Cmd::MarkOut | Cmd::GoToIn | Cmd::GoToOut | Cmd::ClearMarks => "marks",
            Cmd::Insert | Cmd::Overwrite | Cmd::Lift | Cmd::Extract | Cmd::RippleDelete | Cmd::MatchFrame => "edits",
            Cmd::Freeze | Cmd::Reverse | Cmd::Mirror | Cmd::Rotate => "change",
            _ => "first",
        };
        if last.is_some_and(|l| l != kind) {
            items.push(MenuItem::separator());
        }
        last = Some(kind);
        let _ = m;
        items.push(menu_item(*cmd));
    }
    items
}

impl EditSession {
    /// Does what `cmd` says.
    pub fn run(&mut self, cmd: Cmd, cx: &mut Context<Self>) {
        match cmd {
            Cmd::Split => self.split(cx),
            Cmd::DeleteLeft => self.delete_side(true, cx),
            Cmd::DeleteRight => self.delete_side(false, cx),
            Cmd::Freeze => self.freeze(cx),
            Cmd::Reverse => self.reverse(cx),
            Cmd::Mirror => self.mirror(cx),
            Cmd::Rotate => self.rotate(cx),
            Cmd::SelectTool => self.set_tool(Tool::Select, cx),
            Cmd::SplitTool => self.set_tool(Tool::Split, cx),
            Cmd::LeftwardTool => self.set_tool(Tool::Leftward, cx),
            Cmd::RightwardTool => self.set_tool(Tool::Rightward, cx),
            Cmd::RippleTool => self.set_tool(Tool::Ripple, cx),
            Cmd::RollTool => self.set_tool(Tool::Roll, cx),
            Cmd::SlipTool => self.set_tool(Tool::Slip, cx),
            Cmd::SlideTool => self.set_tool(Tool::Slide, cx),
            Cmd::Marker => self.add_marker_here(false, cx),
            Cmd::MarkerOther => self.add_marker_here(true, cx),
            // (the source's when it's focused)
            Cmd::MarkIn if self.source_focused() => self.set_source_mark(true, cx),
            Cmd::MarkOut if self.source_focused() => self.set_source_mark(false, cx),
            Cmd::Play if self.source_focused() => self.source_play(cx),
            Cmd::FrameBack if self.source_focused() => self.source_step(-1, cx),
            Cmd::FrameForward if self.source_focused() => self.source_step(1, cx),
            Cmd::SecondBack if self.source_focused() => self.source_step(-10, cx),
            Cmd::SecondForward if self.source_focused() => self.source_step(10, cx),
            Cmd::MarkIn => self.set_mark(true, cx),
            Cmd::MarkOut => self.set_mark(false, cx),
            Cmd::GoToIn => self.go_to_mark(true, cx),
            Cmd::GoToOut => self.go_to_mark(false, cx),
            Cmd::Insert => self.source_edit(true, cx),
            Cmd::Overwrite => self.source_edit(false, cx),
            Cmd::Lift => self.lift_or_extract(false, cx),
            Cmd::Extract => self.lift_or_extract(true, cx),
            Cmd::RippleDelete => self.ripple_delete(cx),
            Cmd::MatchFrame => self.match_frame(cx),
            Cmd::ClearMarks => self.change(|s| s.range = None, cx),
            Cmd::Snapping => {
                self.snapping = !self.snapping;
                cx.notify();
            }
            Cmd::Magnet => {
                let on = !self.magnet;
                self.set_magnet(on);
                cx.notify();
            }
            Cmd::ZoomIn => {
                self.zoom = (self.zoom * 1.5).min(40.0);
                cx.emit(super::Tick::Timeline);
            }
            Cmd::ZoomOut => {
                self.zoom = (self.zoom / 1.5).max(0.05);
                cx.emit(super::Tick::Timeline);
            }
            Cmd::ZoomFit => self.zoom_to_fit(cx),
            // (inside a scene with nothing picked: back to the show)
            Cmd::Deselect if self.outer_scene().is_some() && self.picked.is_empty() && self.tool == Tool::Select => {
                self.leave_scene(cx)
            }
            Cmd::Deselect => {
                self.pick_only(None);
                self.tool = Tool::Select;
                cx.notify();
            }
            Cmd::Play => self.play(cx),
            Cmd::ShuttleBack | Cmd::ShuttleForward => self.shuttle_key(cmd, false, cx),
            Cmd::ShuttleStop => self.halt(cx),
            Cmd::FrameBack => self.step(-1, cx),
            Cmd::FrameForward => self.step(1, cx),
            Cmd::SecondBack => self.step(-10, cx),
            Cmd::SecondForward => self.step(10, cx),
            Cmd::PreviousCut => self.jump_cut(false, cx),
            Cmd::NextCut => self.jump_cut(true, cx),
            Cmd::Start => self.seek(0, cx),
            Cmd::End => {
                let end = self.seq().map_or(0, |s| s.duration_ms());
                self.seek(end, cx)
            }
            Cmd::VoiceOver => self.voice_over(cx),
            Cmd::Export => self.open_export(cx),
            Cmd::Dub => self.open_dub(cx),
            Cmd::ExportStill => self.export_still_dialog(cx),
            Cmd::ImportCaptions => self.import_captions_dialog(cx),
            Cmd::MakeCompound => self.make_compound(cx),
            Cmd::CloseCompound => self.close_compound(cx),
            Cmd::AdjustmentLayer => self.add_adjustment_layer(cx),
            Cmd::MakeMulticam => self.make_multicam(cx),
            Cmd::DetectScenes => self.open_scenes(cx),
            Cmd::TrackMotion => self.start_tracking(cx),
            Cmd::DuplicateCanvas => self.duplicate_canvas(self.canvas, cx),
            Cmd::AddComposition => self.add_composition(cx),
            Cmd::AddBlock => self.show_pane("editor-blocks", cx),
            Cmd::SaveTemplate => {
                let name = self.project.as_ref().map(|p| p.name.clone());
                if let Some(name) = name {
                    self.save_as_template(&name, cx);
                }
            }
            Cmd::BakeCompositions => self.bake_compositions(cx),
            Cmd::ShowInnerClips => self.toggle_inner_picked(cx),
            Cmd::LanesTray => self.toggle_lanes_tray(cx),
            Cmd::CopyEffects => self.copy_picked_effects(cx),
            Cmd::PasteEffects => self.paste_effects(cx),
            Cmd::Angle1 => self.cut_to_angle(0, cx),
            Cmd::Angle2 => self.cut_to_angle(1, cx),
            Cmd::Angle3 => self.cut_to_angle(2, cx),
            Cmd::Angle4 => self.cut_to_angle(3, cx),
            Cmd::Angle5 => self.cut_to_angle(4, cx),
            Cmd::Angle6 => self.cut_to_angle(5, cx),
            Cmd::Angle7 => self.cut_to_angle(6, cx),
            Cmd::Angle8 => self.cut_to_angle(7, cx),
            Cmd::Angle9 => self.cut_to_angle(8, cx),
            Cmd::Proxies => self.open_proxies(cx),
            Cmd::CollectFiles => self.open_collect(cx),
            Cmd::Versions => self.open_versions(cx),
            Cmd::RateClear => {
                self.rate_keys(Some(0), cx);
            }
            Cmd::RejectMedia => {
                self.rate_keys(None, cx);
            }
        }
    }

    /// A tooltip naming a command and its keys ("Split at the Playhead (⌘B)").
    pub(super) fn tip_for(cmd: Cmd) -> String {
        let keys = cmd.keys();
        if keys.is_empty() { cmd.name().to_string() } else { format!("{} ({})", cmd.name(), display(&keys)) }
    }
}
