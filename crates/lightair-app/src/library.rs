//! The Library (docs/plans/screen-studio.md, "Library"): every recording Lightair made, by
//! workspace. Workspaces down the side, the selection's items as cards grouped by day, and what can
//! be done with them: play, reveal, rename, duplicate, move to another workspace, locate a moved
//! file, move to the Trash (asked first), and bring in older recordings.
//!
//! Each workspace's items come from its recordings index (`lightair_store::recordings`); the
//! media stays where it was recorded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{Datelike, Local, TimeZone};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::Sizable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_host::player::Player;
use lightair_preview::Preview;
use lightair_store::recordings::{self, Index, Item, Kind};

use crate::studio::Studio;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

mod inside;
mod pick;
pub(crate) use inside::part_icon;

/// Where each card is drawn (for picking with a box).
type CardBounds = std::rc::Rc<std::cell::RefCell<HashMap<(PathBuf, Id), Bounds<Pixels>>>>;

/// What the items shown depend on: `indexes_gen`, the selection, the kind and the search.
type ShownKey = (u64, Option<PathBuf>, Option<Kind>, String);
/// The items shown: each one's index folder and the item.
type Shown = std::rc::Rc<Vec<(PathBuf, Item)>>;
/// Per item (by index folder and id), whether files are missing and its thumbnail, if it's there.
type OnDisk = HashMap<(PathBuf, Id), (bool, Option<PathBuf>)>;

/// The workspaces and what's in them, as read from disk.
struct Read {
    workspaces: Vec<WorkspaceEntry>,
    indexes: HashMap<PathBuf, Index>,
    sizes: HashMap<PathBuf, u64>,
    raw_sizes: HashMap<Id, (u64, u64)>,
    checkouts: HashMap<PathBuf, HashMap<String, String>>,
}

impl Read {
    fn from_disk(current: Option<&Path>) -> Read {
        let workspaces = list_workspaces(current);
        let indexes: HashMap<PathBuf, Index> = workspaces.iter().map(|p| (p.dir.clone(), Index::load(&p.dir))).collect();
        let (mut sizes, mut raw_sizes) = (HashMap::new(), HashMap::new());
        for (dir, index) in &indexes {
            let mut all = 0;
            for i in &index.items {
                let (video, rest) = i.sizes();
                all += video + rest;
                if i.kind == Kind::StudioTake {
                    raw_sizes.insert(i.id, (video, rest));
                }
            }
            sizes.insert(dir.clone(), all);
        }
        let checkouts = workspaces.iter().map(|p| (p.dir.clone(), checkouts(&p.dir))).collect();
        Read { workspaces, indexes, sizes, raw_sizes, checkouts }
    }
}

/// A workspace in the side list.
#[derive(Clone)]
pub(crate) struct WorkspaceEntry {
    pub name: String,
    pub dir: PathBuf,
}

/// What's playing in the player.
struct Playing {
    source: Source,
    title: String,
    /// The seek bar's place on screen, for clicks.
    bar: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// A file's player: what it last said (playing, time, length, picture size), and when that
    /// last changed (it's drawn each frame while it plays, and for a moment after a change).
    last: Option<(bool, u64, u64, (u32, u32))>,
    changed: std::time::Instant,
}

/// A file as it is, or a Studio take as it'll look once edited (its layers, zooms and pointer).
enum Source {
    File { player: Arc<Player>, preview: Preview },
    Take(Box<crate::editor::take_player::TakePlayer>),
}

impl Playing {
    fn new(source: Source, title: String) -> Playing {
        Playing { source, title, bar: Default::default(), last: None, changed: std::time::Instant::now() }
    }

    /// Whether it should be drawn again next frame: a take while it loads its frame, plays or
    /// seeks; a file while it plays, and for a moment after anything about it changed (a seek's
    /// frame comes a little after).
    fn moving(&mut self) -> bool {
        match &mut self.source {
            Source::File { player, .. } => {
                let s = player.status();
                // (opening or buffering: its first picture or the playing comes by itself)
                use lightair_host::media::MediaState;
                let playing = matches!(s.state, MediaState::Playing | MediaState::Opening | MediaState::Buffering);
                let now = (playing, s.time_ms.max(0) as u64, s.duration_ms.max(0) as u64, player.size());
                if self.last != Some(now) {
                    self.last = Some(now);
                    self.changed = std::time::Instant::now();
                }
                playing || self.changed.elapsed() < std::time::Duration::from_secs(1)
            }
            Source::Take(t) => t.tick(),
        }
    }

    /// Whether it plays, where it is and how long it is (ms).
    fn status(&self) -> (bool, u64, u64) {
        match &self.source {
            Source::File { player, .. } => {
                let s = player.status();
                (s.state == lightair_host::media::MediaState::Playing, s.time_ms.max(0) as u64, s.duration_ms.max(0) as u64)
            }
            Source::Take(t) => {
                let (time, duration) = t.time();
                (t.is_playing(), time, duration)
            }
        }
    }

    fn toggle(&mut self) {
        self.changed = std::time::Instant::now();
        match &mut self.source {
            Source::File { player, .. } => player.toggle(),
            Source::Take(t) => t.toggle(),
        }
    }

    fn seek(&mut self, ms: u64) {
        self.changed = std::time::Instant::now();
        match &mut self.source {
            Source::File { player, .. } => player.seek(ms as i64),
            Source::Take(t) => t.seek(ms),
        }
    }
}

pub struct Library {
    studio: Entity<Studio>,
    workspaces: Vec<WorkspaceEntry>,
    /// `None`: All recordings.
    selected: Option<PathBuf>,
    indexes: HashMap<PathBuf, Index>,
    /// Items Lightair Editor has checked out, per workspace: item id → the device's name
    /// (`checkouts.json`, shell/editor_sync.rs).
    checkouts: HashMap<PathBuf, HashMap<String, String>>,
    /// Bytes per workspace (counted on reload).
    sizes: HashMap<PathBuf, u64>,
    /// Of each recording made with Raw on: its finished video's bytes, and its parts'.
    raw_sizes: HashMap<Id, (u64, u64)>,
    seen_version: Option<u64>,
    /// Reads of the workspaces so far (the last one counts), and the Library version being read
    /// off the window's thread.
    reads: u64,
    reading: Option<u64>,
    /// Counts changes to `indexes` (a read, a save); the items shown, worked out once per change
    /// of them or of the search, kind or selection; and per item whether files are missing and its
    /// thumbnail (if it's there), looked at once per change of `indexes`.
    indexes_gen: u64,
    shown_cache: std::cell::RefCell<Option<(ShownKey, Shown)>>,
    on_disk: std::cell::RefCell<(u64, OnDisk)>,
    /// When `on_disk` was last emptied.
    on_disk_at: std::cell::Cell<Option<std::time::Instant>>,
    search: Entity<InputState>,
    kind: Option<Kind>,
    renaming: Option<(PathBuf, Id, Entity<InputState>)>,
    /// What's to go to the Trash (asked first): one item or several.
    confirm_trash: Vec<(PathBuf, Id)>,
    playing: Option<Playing>,
    note: Option<SharedString>,
    /// Asked for by "Open in Editor": the window switches to the Editor.
    pub open_in_editor: Option<(PathBuf, Id)>,
    /// Items asked for in the Editor together (the window takes them there).
    pub open_many: Option<Vec<Id>>,
    /// The items picked, the last one picked alone (for ⇧-click runs), a box being dragged to
    /// pick, and where the cards and the cards' area are.
    picked: Vec<(PathBuf, Id)>,
    anchor: Option<(PathBuf, Id)>,
    marquee: Option<pick::Marquee>,
    card_bounds: CardBounds,
    body_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
    /// Parts of a studio_take asked for in the Editor (the window takes them there).
    pub open_parts: Option<Vec<lightair_render::sequence::Part>>,
    /// Takes opened to show their parts, and their parts (`None`: being read).
    inside_open: std::collections::HashSet<Id>,
    inside: HashMap<Id, Option<Vec<lightair_render::sequence::Part>>>,
    /// Each raw recording's guests' own files, as last read (`inside::GuestFiles`).
    guest_files: HashMap<Id, Vec<inside::GuestFiles>>,
    /// Raw recordings whose guests are being read (again every 2 s while files are coming).
    guests_reading: std::collections::HashSet<Id>,
    /// Each raw recording's own cameras and screens (its guests' cameras are lettered after
    /// its own).
    host_pictures: HashMap<Id, (usize, usize)>,
    /// Asked for: open this workspace / make one with this name (the window does it).
    pub open_workspace: Option<PathBuf>,
    pub new_workspace: Option<String>,
    /// The new workspace's name, being typed.
    naming: Option<Entity<InputState>>,
    /// How far the selection bar and the note bar are revealed (0 to 1), and the note last
    /// shown (kept while its bar closes).
    bars: (ui::motion::Eased, ui::motion::Eased),
    last_note: Option<SharedString>,
    bar_count: std::cell::Cell<usize>,
    /// Something drawn this time is still moving (a card's selection fading): draw again.
    moving: std::cell::Cell<bool>,
    _subscriptions: Vec<Subscription>,
}

/// The workspaces in Lightair's Workspaces folder (packages with a workspace.json), by name; and
/// the open one, wherever it is.
pub(crate) fn list_workspaces(current: Option<&Path>) -> Vec<WorkspaceEntry> {
    let name_of = |dir: &Path| -> Option<String> {
        let text = std::fs::read_to_string(lightair_store::manifest(dir)).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        v["name"].as_str().map(String::from)
    };
    // the Workspaces folder, and the open workspace's own folder (where its new workspaces go)
    let mut folders = vec![lightair_platform::paths::workspaces_dir()];
    if let Some(parent) = current.and_then(Path::parent).filter(|p| *p != folders[0]) {
        folders.push(parent.to_path_buf());
    }
    let mut out: Vec<WorkspaceEntry> = folders
        .iter()
        .flat_map(|f| std::fs::read_dir(f).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|d| d.extension().is_some_and(|e| e == "lightair"))
        .filter_map(|dir| Some(WorkspaceEntry { name: name_of(&dir)?, dir }))
        .collect();
    if let Some(cur) = current
        && !out.iter().any(|p| p.dir == cur)
        && let Some(name) = name_of(cur)
    {
        out.push(WorkspaceEntry { name, dir: cur.to_path_buf() });
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    // workspaces sharing a name are told apart by their folder
    let names: Vec<String> = out.iter().map(|p| p.name.clone()).collect();
    for p in &mut out {
        if names.iter().filter(|n| **n == p.name).count() > 1
            && let Some(folder) = p.dir.file_name()
        {
            p.name = format!("{} ({})", p.name, folder.to_string_lossy());
        }
    }
    out
}

/// "Today", "Yesterday", or the date.
fn day_label(ms: i64) -> String {
    let Some(t) = Local.timestamp_millis_opt(ms).single() else { return "Unknown date".into() };
    let today = Local::now().date_naive();
    match (today - t.date_naive()).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if t.year() == today.year() => t.format("%A %-d %B").to_string(),
        _ => t.format("%-d %B %Y").to_string(),
    }
}

/// 1:05, 1:02:03.
fn duration_label(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// 210 KB, 812 MB, 3.4 GB.
fn bytes_label(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).ceil())
    }
}

/// Whether items of `kind` show under the filter `shown`: a recording with its parts kept is a
/// recording too.
fn of_kind(kind: Kind, shown: Kind) -> bool {
    kind == shown || (shown == Kind::Recording && kind == Kind::StudioTake)
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Recording => "video",
        Kind::StudioTake => "video",
        Kind::Clip => "scissors",
        Kind::Multitrack => "audio-lines",
        Kind::Export => "film",
    }
}

impl Library {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search titles, files and markers"));
        let subs = vec![cx.subscribe(&search, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        })];
        let selected = studio.read(cx).workspace_dir();
        Library {
            studio,
            workspaces: Vec::new(),
            selected,
            indexes: HashMap::new(),
            checkouts: HashMap::new(),
            sizes: HashMap::new(),
            raw_sizes: HashMap::new(),
            seen_version: None,
            reads: 0,
            reading: None,
            indexes_gen: 0,
            shown_cache: Default::default(),
            on_disk: Default::default(),
            on_disk_at: Default::default(),
            search,
            kind: None,
            renaming: None,
            confirm_trash: Vec::new(),
            playing: None,
            note: None,
            open_in_editor: None,
            open_parts: None,
            open_many: None,
            picked: Vec::new(),
            anchor: None,
            marquee: None,
            card_bounds: Default::default(),
            body_bounds: Default::default(),
            inside_open: Default::default(),
            inside: HashMap::new(),
            guest_files: HashMap::new(),
            guests_reading: Default::default(),
            host_pictures: HashMap::new(),
            open_workspace: None,
            new_workspace: None,
            naming: None,
            bars: (ui::motion::Eased::new(0.0), ui::motion::Eased::new(0.0)),
            last_note: None,
            bar_count: Default::default(),
            moving: Default::default(),
            _subscriptions: subs,
        }
    }

    /// Reads the workspaces and their indexes again (when shown, and when a recording finishes).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let current = self.studio.read(cx).workspace_dir();
        let version = self.studio.read(cx).library_version;
        self.reads += 1;
        self.reading = None;
        self.take_read(Read::from_disk(current.as_deref()), version, cx);
    }

    /// As `reload`, read off the window's thread (the Library changed while it shows); what's
    /// shown meanwhile is the last read.
    fn reload_later(&mut self, cx: &mut Context<Self>) {
        let version = self.studio.read(cx).library_version;
        if self.reading == Some(version) {
            return;
        }
        let current = self.studio.read(cx).workspace_dir();
        self.reads += 1;
        self.reading = Some(version);
        let read_no = self.reads;
        let read = cx.background_executor().spawn(async move { Read::from_disk(current.as_deref()) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                // (a later read, made since, counts instead)
                if this.reads == read_no {
                    this.reading = None;
                    this.take_read(read, version, cx);
                }
            });
        })
        .detach();
    }

    fn take_read(&mut self, read: Read, version: u64, cx: &mut Context<Self>) {
        self.workspaces = read.workspaces;
        self.indexes = read.indexes;
        self.sizes = read.sizes;
        self.raw_sizes = read.raw_sizes;
        self.checkouts = read.checkouts;
        self.indexes_gen += 1;
        if self.selected.as_ref().is_some_and(|s| !self.workspaces.iter().any(|p| &p.dir == s)) {
            self.selected = None;
        }
        self.seen_version = Some(version);
        // raw recordings' guests (their files may still be coming)
        let raws: Vec<Item> = self
            .indexes
            .values()
            .flat_map(|i| i.items.iter().filter(|i| matches!(i.kind, Kind::StudioTake | Kind::Recording)).cloned())
            .collect();
        for item in raws {
            self.read_guests(&item, cx);
        }
        cx.notify();
    }

    fn save(&mut self, workspace: &Path) {
        // (every change to an index is saved: what's shown is worked out again)
        self.indexes_gen += 1;
        // a read from disk under way began before this change: let go of it (the next draw reads
        // again, the change included)
        self.reads += 1;
        self.reading = None;
        if let Some(index) = self.indexes.get(workspace)
            && let Err(e) = index.save(workspace)
        {
            self.note = Some(format!("Couldn't save the Library: {e}").into());
        }
        self.sizes.insert(workspace.to_path_buf(), self.indexes.get(workspace).map_or(0, Index::bytes));
    }

    /// The items shown: the selection's, filtered, newest first, with their workspace.
    fn shown(&self, cx: &App) -> Vec<(PathBuf, Item)> {
        self.shown_now(cx).as_ref().clone()
    }

    /// `shown`, worked out again only when the indexes, the selection, the kind or the search
    /// changed.
    fn shown_now(&self, cx: &App) -> std::rc::Rc<Vec<(PathBuf, Item)>> {
        let query = self.search.read(cx).value().to_string();
        let key: ShownKey = (self.indexes_gen, self.selected.clone(), self.kind, query);
        if let Some((k, items)) = &*self.shown_cache.borrow()
            && *k == key
        {
            return items.clone();
        }
        let query = &key.3;
        let mut out: Vec<(PathBuf, Item)> = self
            .indexes
            .iter()
            .filter(|(dir, _)| self.selected.as_ref().is_none_or(|s| s == *dir))
            .flat_map(|(dir, index)| index.items.iter().map(move |i| (dir.clone(), i.clone())))
            .filter(|(_, i)| self.kind.is_none_or(|k| of_kind(i.kind, k)) && i.matches(query))
            .collect();
        out.sort_by_key(|(_, i)| std::cmp::Reverse(i.started_ms));
        let out = std::rc::Rc::new(out);
        *self.shown_cache.borrow_mut() = Some((key, out.clone()));
        out
    }

    /// Whether some of an item's files are missing, and its thumbnail if it's there (looked at
    /// once per change of the indexes, and again every 10 seconds: a drive unplugged or back).
    fn on_disk(&self, workspace: &Path, item: &Item) -> (bool, Option<PathBuf>) {
        let mut seen = self.on_disk.borrow_mut();
        let due = self.on_disk_at.get().is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(10));
        if seen.0 != self.indexes_gen || due {
            *seen = (self.indexes_gen, HashMap::new());
            self.on_disk_at.set(Some(std::time::Instant::now()));
        }
        seen.1
            .entry((workspace.to_path_buf(), item.id))
            .or_insert_with(|| (!item.missing().is_empty(), crate::take_stills::shown(workspace, item)))
            .clone()
    }

    // ------------------------------------------------------------ actions

    pub(crate) fn play(&mut self, workspace: &Path, id: Id, cx: &mut Context<Self>) {
        let Some(item) = self.indexes.get(workspace).and_then(|i| i.get(id)).cloned() else { return };
        // its finished video
        let video = item.videos().map(|f| f.path.clone()).find(|p| p.exists());
        if let Some(video) = video {
            return self.play_file(video, item.title, cx);
        }
        // only parts (from before Raw was a switch, or its video is gone): as they'll look once edited
        // (their looks are the workspace's)
        if item.kind == Kind::StudioTake && item.files.iter().any(|f| f.path.exists()) {
            let looks = workspace.join("recordings").join("edits");
            if let Some(folder) = inside::studio_take_folder(&item) {
                let duration_ms = item.duration_ms.unwrap_or(0);
                crate::studio::seed_take_look(&looks, item.id, &folder, duration_ms, self.studio.read(cx).workspace());
            }
            self.play_take(item, Some(looks), cx);
            return;
        }
        // the first file that's there: the program's video, or the first audio file
        let Some(path) = item.files.iter().map(|f| f.path.clone()).find(|p| p.exists() && !p.extension().is_some_and(|e| e == "json")) else {
            self.note = Some("Its files aren't where they were. Locate them first.".into());
            cx.notify();
            return;
        };
        self.play_file(path, item.title, cx);
    }

    /// Plays a Studio take as it'll look once edited (its looks in `looks`).
    pub(crate) fn play_take(&mut self, item: lightair_store::recordings::Item, looks: Option<PathBuf>, cx: &mut Context<Self>) {
        self.close_player(cx);
        let title = item.title.clone();
        let take = crate::editor::take_player::TakePlayer::open(item, looks);
        let mut take = Box::new(take);
        // drawn again once it's read (it then plays)
        for read in [take.when_read(), take.when_found()].into_iter().flatten() {
            cx.spawn(async move |this, cx| {
                if read.await.is_ok() {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
        }
        self.playing = Some(Playing::new(Source::Take(take), title));
        cx.notify();
    }

    /// Plays `path` in the player (`title` over it).
    pub(crate) fn play_file(&mut self, path: PathBuf, title: impl Into<String>, cx: &mut Context<Self>) {
        let opened = self.studio.read(cx).engine().call(move |_| Player::open(&path).map(Arc::new));
        let Some(player) = opened else {
            self.note = Some("Lightair couldn't open it.".into());
            cx.notify();
            return;
        };
        let preview = Preview::attach();
        preview.set_own_size(true);
        preview.set_size(Some((1280, 720)));
        preview.set_source(player.source_ref());
        self.playing = Some(Playing::new(Source::File { player, preview }, title.into()));
        cx.notify();
    }

    fn close_player(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.playing.take()
            && let Source::File { player, preview } = p.source
        {
            preview.set_source(None);
            // the player goes on the engine thread, with the engine's other work
            self.studio.read(cx).engine().post(move |_| drop(player));
        }
        cx.notify();
    }

    fn reveal(&mut self, workspace: &Path, id: Id, cx: &mut Context<Self>) {
        let Some(item) = self.indexes.get(workspace).and_then(|i| i.get(id)) else { return };
        let target = item.main_file().map(Path::to_path_buf);
        match target {
            Some(p) => {
                if let Err(e) = lightair_platform::files::reveal(&p) {
                    self.note = Some(format!("Couldn't show it: {e}").into());
                }
            }
            None => self.note = Some("Its files aren't where they were. Locate them first.".into()),
        }
        cx.notify();
    }

    /// The item's file on the clipboard, as a file (pastes into Messages, Mail, Slack, Finder).
    fn copy_file(&mut self, workspace: &Path, id: Id, cx: &mut Context<Self>) {
        let Some(item) = self.indexes.get(workspace).and_then(|i| i.get(id)) else { return };
        let target = item.main_file().map(Path::to_path_buf);
        self.note = Some(match target {
            Some(p) if lightair_platform::clipboard::copy_file(&p) => "Copied the file.".into(),
            Some(_) => "Couldn't copy the file.".into(),
            None => "Its files aren't where they were. Locate them first.".into(),
        });
        cx.notify();
    }

    fn start_rename(&mut self, workspace: PathBuf, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.indexes.get(&workspace).and_then(|i| i.get(id)).map(|i| i.title.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| {
            s.set_value(title, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_rename(cx);
            }
        });
        self._subscriptions.push(sub);
        self.renaming = Some((workspace, id, input));
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        let Some((workspace, id, input)) = self.renaming.take() else { return };
        let title = input.read(cx).value().trim().to_string();
        if !title.is_empty()
            && let Some(item) = self.indexes.get_mut(&workspace).and_then(|i| i.get_mut(id))
        {
            item.title = title;
            self.save(&workspace);
        }
        cx.notify();
    }

    fn duplicate(&mut self, workspace: PathBuf, id: Id, cx: &mut Context<Self>) {
        let result = self.indexes.get_mut(&workspace).map(|i| i.duplicate(id));
        match result {
            Some(Ok(copy)) => {
                self.save(&workspace);
                self.note = Some(format!("Made “{}”", copy.title).into());
            }
            Some(Err(e)) => self.note = Some(format!("Couldn't duplicate it: {e}").into()),
            None => {}
        }
        cx.notify();
    }

    fn move_to(&mut self, from: PathBuf, to: PathBuf, id: Id, cx: &mut Context<Self>) {
        // the open copies of both indexes are what's saved
        for dir in [&from, &to] {
            self.save(dir);
        }
        match recordings::move_item(&from, &to, id) {
            Ok(_) => {
                let name = self.workspaces.iter().find(|p| p.dir == to).map(|p| p.name.clone()).unwrap_or_default();
                self.note = Some(format!("Moved to {name}").into());
            }
            Err(e) => self.note = Some(format!("Couldn't move it: {e}").into()),
        }
        self.reload(cx);
    }

    fn locate(&mut self, workspace: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Look in this folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let found = this.indexes.get_mut(&workspace).map_or(0, |i| i.locate_in(&folder));
                this.save(&workspace);
                this.note = Some(match found {
                    0 => "Nothing missing was in that folder.".into(),
                    1 => "Found 1 file.".into(),
                    n => format!("Found {n} files.").into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// A studio_take, with its edit, copied into a folder the user picks, to give or keep.
    fn export_package(&mut self, workspace: PathBuf, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.indexes.get(&workspace).and_then(|i| i.get(id)).cloned() else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Put the package here".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let edit = workspace.join("recordings").join("edits").join(format!("{id}.json"));
            let result = recordings::export_package(&item, Some(&edit), &folder);
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match result {
                    Ok(p) => format!("Saved {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).into(),
                    Err(e) => format!("Couldn't save the package: {e}").into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn add_existing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.selected.clone().or_else(|| self.studio.read(cx).workspace_dir()) else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add the recordings in this folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let index = this.indexes.entry(workspace.clone()).or_default();
                let found = index.existing_in(&folder);
                let n = found.len();
                index.items.extend(found);
                this.save(&workspace);
                this.note = Some(match n {
                    0 => "No new recordings in that folder.".into(),
                    1 => "Added 1 recording.".into(),
                    n => format!("Added {n} recordings.").into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn trash(&mut self, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.confirm_trash);
        let (mut moved, mut failed) = (0, None);
        for (workspace, id) in &items {
            match self.indexes.get_mut(workspace).map(|i| i.trash(*id, lightair_platform::files::trash)) {
                Some(Ok(())) => moved += 1,
                Some(Err(e)) => failed = Some(e.to_string()),
                None => {}
            }
            self.picked.retain(|p| p != &(workspace.clone(), *id));
        }
        let workspaces: std::collections::HashSet<PathBuf> = items.iter().map(|(p, _)| p.clone()).collect();
        for p in workspaces {
            self.save(&p);
        }
        self.note = Some(match failed {
            Some(e) => format!("Couldn't move it to the {}: {e}", trash_name()).into(),
            None if moved == 1 => format!("Moved to the {}", trash_name()).into(),
            None => format!("{moved} items moved to the {}", trash_name()).into(),
        });
        cx.notify();
    }

    /// A field for the new workspace's name; Enter makes it, Escape (or leaving it empty) doesn't.
    pub(crate) fn start_new_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Workspace name"));
        input.update(cx, |s, cx| s.focus(window, cx));
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                this.naming = None;
                if !name.is_empty() {
                    this.new_workspace = Some(name);
                }
                cx.notify();
            }
            InputEvent::Blur if input.read(cx).value().trim().is_empty() => {
                this.naming = None;
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        self.naming = Some(input);
        cx.notify();
    }

    // ------------------------------------------------------------ view

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |dir: Option<&PathBuf>| -> usize {
            self.indexes.iter().filter(|(d, _)| dir.is_none_or(|x| x == *d)).map(|(_, i)| i.items.len()).sum()
        };
        let row = |id: SharedString, icon: &'static str, label: String, n: usize, on: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()))
                .hover(|d| d.bg(tok::bg_selected()))
                .child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary()))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .child(div().flex_none().text_size(px(11.)).text_color(tok::text_tertiary()).child(n.to_string()))
        };
        let total: u64 = self.sizes.values().sum();
        let mut list = div().flex().flex_col().gap_0p5().child(
            row("lib-all".into(), "library", "All recordings".into(), count(None), self.selected.is_none())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.selected = None;
                    cx.notify();
                })),
        );
        list = list.child(
            div()
                .flex()
                .items_center()
                .pt_3()
                .pb_1()
                .pl_2()
                .child(div().flex_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child("WORKSPACES"))
                .child(
                    ui::icon_button("lib-new-workspace", "plus", tok::text_secondary())
                        .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("New workspace").build(w, cx))
                        .on_click(cx.listener(|this, _, window, cx| this.start_new_workspace(window, cx))),
                ),
        );
        if let Some(input) = &self.naming {
            list = list.child(div().px_1().pb_1().child(TextInput::new(input).small()));
        }
        let current = self.studio.read(cx).workspace_dir();
        for (n, p) in self.workspaces.iter().enumerate() {
            let dir = p.dir.clone();
            let on = self.selected.as_ref() == Some(&p.dir);
            let open = current.as_ref() == Some(&p.dir);
            let menu = {
                let (me, dir) = (cx.entity().downgrade(), p.dir.clone());
                move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                    let (me2, dir2) = (me.clone(), dir.clone());
                    menu.item(PopupMenuItem::new("Open workspace").icon(ui::icon("folder-open")).disabled(open).on_click(move |_, _, cx| {
                        if let Some(me) = me2.upgrade() {
                            me.update(cx, |this, cx| {
                                this.open_workspace = Some(dir2.clone());
                                cx.notify();
                            });
                        }
                    }))
                    .item(PopupMenuItem::new(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }).icon(ui::icon("folder")).on_click({
                        let dir = dir.clone();
                        move |_, _, _| {
                            let _ = lightair_platform::files::reveal(&dir);
                        }
                    }))
                }
            };
            list = list.child(
                row(SharedString::from(format!("lib-workspace-{n}")), if open { "folder-open" } else { "folder" }, p.name.clone(), count(Some(&p.dir)), on)
                    .when(open, |d| d.child(div().size(px(6.)).rounded_full().bg(tok::ok())))
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(if open { "Open now" } else { "Double-click to open" }).build(w, cx)
                    })
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        this.selected = Some(dir.clone());
                        if ev.click_count() >= 2 && !open {
                            this.open_workspace = Some(dir.clone());
                        }
                        cx.notify();
                    }))
                    .context_menu(menu),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(232.))
            .h_full()
            .p_2()
            .gap_2()
            .border_r_1()
            .border_color(tok::border())
            .bg(tok::bg_panel())
            .child(div().id("lib-workspaces").flex_1().min_h_0().scroll_y("lib-workspaces").child(list))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(tok::border())
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!(
                        "{} in {} {}",
                        bytes_label(total),
                        count(None),
                        if count(None) == 1 { "item" } else { "items" }
                    )))
                    .child(
                        Button::new("lib-add-existing")
                            .label("Add existing recordings…")
                            .icon(ui::icon("folder-plus"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| this.add_existing(window, cx))),
                    ),
            )
    }

    fn filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .px_2()
                .py_0p5()
                .rounded(px(6.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                .when(!on, |d| d.text_color(tok::text_secondary()))
                .hover(|d| d.bg(tok::bg_selected()))
                .child(label)
        };
        let mut row = div().flex().items_center().gap_1().child(chip("lib-kind-all", "All", self.kind.is_none()).on_click(
            cx.listener(|this, _, _, cx| {
                this.kind = None;
                cx.notify();
            }),
        ));
        for (n, k) in Kind::ALL.into_iter().enumerate() {
            let ids = ["lib-kind-0", "lib-kind-1", "lib-kind-2", "lib-kind-3", "lib-kind-4"];
            row = row.child(chip(ids[n], k.label(), self.kind == Some(k)).on_click(cx.listener(move |this, _, _, cx| {
                this.kind = Some(k);
                cx.notify();
            })));
        }
        row
    }

    fn card(&self, workspace: &Path, item: &Item, n: usize, cx: &mut Context<Self>) -> AnyElement {
        let (dir, id) = (workspace.to_path_buf(), item.id);
        let inside_dir = dir.clone();
        let checked_out = self.checkouts.get(workspace).and_then(|c| c.get(&item.id.to_string())).cloned();
        let (missing, thumbnail) = self.on_disk(workspace, item);
        let when = Local.timestamp_millis_opt(item.started_ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
        // its canvases (a recording of several)
        let raw = item.kind == Kind::StudioTake;
        let mut detail = vec![when];
        match self.raw_sizes.get(&id).filter(|_| raw) {
            // with its parts kept: how large each side is
            Some((video, parts)) => {
                if *video > 0 {
                    detail.push(format!("Video {}", bytes_label(*video)));
                }
                detail.push(format!("Parts {}", bytes_label(*parts)));
            }
            None => {
                detail.push(if raw { Kind::Recording } else { item.kind }.label().to_string());
                let canvases: Vec<String> = item.files.iter().filter_map(|f| f.canvas.clone()).collect();
                if !canvases.is_empty() {
                    detail.push(canvases.join(" + "));
                }
            }
        }
        let renaming = self.renaming.as_ref().filter(|(d, i, _)| *d == dir && *i == id).map(|(_, _, input)| input.clone());
        let workspace_name = (self.selected.is_none())
            .then(|| self.workspaces.iter().find(|p| p.dir == dir).map(|p| p.name.clone()))
            .flatten();

        let thumb = div()
            .relative()
            .w_full()
            .h(px(135.))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(tok::bg_canvas_well())
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match &thumbnail {
                Some(path) => d.child(img(path.clone()).size_full().object_fit(ObjectFit::Cover)),
                None => d.child(ui::icon(kind_icon(item.kind)).size(px(28.)).text_color(tok::text_tertiary())),
            })
            .when_some(item.duration_ms, |d, ms| {
                d.child(
                    div()
                        .absolute()
                        .right(px(6.))
                        .bottom(px(6.))
                        .px_1p5()
                        .rounded(px(4.))
                        .bg(rgba(0x0000_00b0))
                        .text_size(px(11.))
                        .font_family(crate::ui::MONO)
                        .text_color(rgb(0xFFFFFF))
                        .child(duration_label(ms)),
                )
            })
            .when(!item.markers.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(6.))
                        .bottom(px(6.))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1p5()
                        .rounded(px(4.))
                        .bg(rgba(0x0000_00b0))
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFF))
                        .child(ui::icon("bookmark").size(px(10.)))
                        .child(item.markers.len().to_string()),
                )
            })
            .when(missing, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_1()
                        .bg(rgba(0x0000_00c0))
                        .child(ui::icon("file-question").size(px(20.)).text_color(tok::warn()))
                        .child(div().text_size(px(12.)).text_color(rgb(0xFFFFFF)).child("Missing")),
                )
            });

        let menu = {
            let (me, dir, workspaces, title, kind) = (cx.entity().downgrade(), dir.clone(), self.workspaces.clone(), item.title.clone(), item.kind);
            move |mut menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                let act = |f: fn(&mut Library, PathBuf, Id, &mut Window, &mut Context<Library>)| {
                    let (me, dir) = (me.clone(), dir.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| f(this, dir.clone(), id, window, cx));
                        }
                    }
                };
                menu = menu
                    .item(PopupMenuItem::new("Play").icon(ui::icon("play")).on_click(act(|t, d, i, _, cx| t.play(&d, i, cx))))
                    .item(PopupMenuItem::new("Open in Editor").icon(ui::icon("scissors")).on_click(act(|t, d, i, _, cx| {
                        t.open_in_editor = Some((d, i));
                        cx.notify();
                    })))
                    .item(
                        PopupMenuItem::new(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" })
                            .icon(ui::icon("folder-open"))
                            .on_click(act(|t, d, i, _, cx| t.reveal(&d, i, cx))),
                    )
                    .item(PopupMenuItem::new("Copy file").icon(ui::icon("copy")).on_click(act(|t, d, i, _, cx| t.copy_file(&d, i, cx))))
                    .separator()
                    .item(PopupMenuItem::new("Rename…").icon(ui::icon("pencil")).on_click(act(|t, d, i, w, cx| t.start_rename(d, i, w, cx))))
                    .item(PopupMenuItem::new("Duplicate").icon(ui::icon("copy")).on_click(act(|t, d, i, _, cx| t.duplicate(d, i, cx))));
                let others: Vec<WorkspaceEntry> = workspaces.iter().filter(|p| p.dir != dir).cloned().collect();
                if !others.is_empty() {
                    let (me, dir) = (me.clone(), dir.clone());
                    menu = menu.submenu_with_icon(Some(ui::icon("folder-input")), "Move to workspace", window, cx, move |mut sub, _, _| {
                        for p in &others {
                            let (me, from, to) = (me.clone(), dir.clone(), p.dir.clone());
                            sub = sub.item(PopupMenuItem::new(p.name.clone()).on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| this.move_to(from.clone(), to.clone(), id, cx));
                                }
                            }));
                        }
                        sub
                    });
                }
                if kind == Kind::StudioTake {
                    menu = menu.item(PopupMenuItem::new("Export package…").icon(ui::icon("package")).on_click(act(|t, d, i, w, cx| t.export_package(d, i, w, cx))));
                }
                if missing {
                    menu = menu.item(PopupMenuItem::new("Locate…").icon(ui::icon("search")).on_click(act(|t, d, _, w, cx| t.locate(d, w, cx))));
                }
                let _ = &title;
                menu.separator().item(
                    PopupMenuItem::new(format!("Move to {}…", trash_name())).icon(ui::icon("trash")).on_click(act(|t, d, i, _, cx| {
                        t.confirm_trash = vec![(d, i)];
                        cx.notify();
                    })),
                )
            }
        };

        let picked = self.is_picked(&dir, id);
        let now = std::time::Instant::now();
        let lit = ui::motion::remembered(
            &SharedString::from(format!("lib-card-lit-{}-{id}", dir.display())).into(),
            if picked { 1.0 } else { 0.0 },
            now,
        );
        if lit.moving(now) {
            self.moving.set(true);
        }
        let lit = lit.value(now);
        // a raw recording's card widens while its parts are open (its guests' rows need the room)
        let wide = ui::motion::remembered(
            &SharedString::from(format!("lib-card-wide-{}-{id}", dir.display())).into(),
            if self.inside_open.contains(&id) && self.guest_files.get(&id).is_some_and(|g| !g.is_empty()) { 1.0 } else { 0.0 },
            now,
        );
        if wide.moving(now) {
            self.moving.set(true);
        }
        let card_w = 240.0 + 120.0 * wide.value(now);
        let (bounds, key, pdir) = (self.card_bounds.clone(), (dir.clone(), id), dir.clone());
        div()
            .id(("lib-card", n))
            .relative()
            .flex()
            .flex_col()
            .gap_1p5()
            .w(px(card_w))
            .p_1p5()
            .rounded(px(10.))
            .cursor_pointer()
            .border_2()
            .border_color(ui::motion::mix_color(rgba(0x00000000).into(), tok::accent_primary(), lit))
            .bg(ui::motion::mix_color(rgba(0x00000000).into(), tok::bg_selected(), lit))
            .hover(|d| d.bg(tok::bg_raised()))
            .child(canvas(move |b, _, _| {
                bounds.borrow_mut().insert(key.clone(), b);
            }, |_, _, _, _| {}).absolute().size_full())
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.pick_card(&pdir, id, ev.modifiers, cx);
            }))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    let dir = dir.clone();
                    this.play(&dir, id, cx);
                }
            }))
            .child(thumb)
            .child(match renaming {
                Some(input) => TextInput::new(&input).small().into_any_element(),
                None => div()
                    .px_0p5()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(item.title.clone()))
                    // its parts are kept
                    .when(raw, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(tok::border_strong())
                                .text_size(px(10.))
                                .line_height(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tok::text_secondary())
                                .child("Raw"),
                        )
                    })
                    .into_any_element(),
            })
            .child(
                div()
                    .px_0p5()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(11.))
                    .text_color(tok::text_tertiary())
                    .child(match workspace_name {
                        Some(p) => format!("{} · {p}", detail.join(" · ")),
                        None => detail.join(" · "),
                    }),
            )
            .when_some(checked_out, |d, device| {
                d.child(
                    div()
                        .px_0p5()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(11.))
                        .text_color(tok::warn())
                        .child(format!("Being edited on {device}")),
                )
            })
            // its guests' files still coming: whose, and how far
            .children(self.guest_pill(item).map(|p| div().px_0p5().flex().child(p)))
            // a guest's file dropped on it: added as Add a guest's file… adds one
            .when(matches!(item.kind, Kind::StudioTake | Kind::Recording), |d| {
                let it = item.clone();
                d.drag_over::<ExternalPaths>(|s, _, _, _| s.border_color(tok::accent_primary()).bg(tok::bg_selected())).on_drop(
                    cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                        cx.stop_propagation();
                        this.drop_guest_files(&it, paths.paths().to_vec(), cx);
                    }),
                )
            })
            .when(item.kind == Kind::StudioTake, |d| {
                let open = self.inside_open.contains(&item.id);
                let it = item.clone();
                d.child(
                    div()
                        .id(("lib-inside", n))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_0p5()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.text_color(tok::text()))
                        .child(ui::icon(if open { "chevron-down" } else { "chevron-right" }).size(px(12.)))
                        .child(match self.inside.get(&item.id).and_then(Option::as_ref) {
                            Some(p) if p.len() == 1 => "1 part".to_string(),
                            Some(p) => format!("{} parts", p.len()),
                            None => "Parts".to_string(),
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_inside(&it, cx)
                        })),
                )
                .children(self.inside_list(&inside_dir, item, n, cx))
            })
            .context_menu(menu)
            .into_any_element()
    }

    /// Stands in for a card far out of sight, as large as it was; come near after all (a long jump of the
    /// scroll), it asks for a frame with the card.
    fn far_card(&self, workspace: &Path, id: Id, was: Size<Pixels>, height: Pixels) -> AnyElement {
        let (bounds, key) = (self.card_bounds.clone(), (workspace.to_path_buf(), id));
        div()
            .flex_none()
            .w(was.width)
            .h(was.height)
            .child(
                canvas(
                    move |b, window, _| {
                        if b.bottom() > px(0.) && b.top() < height {
                            window.request_animation_frame();
                        }
                        bounds.borrow_mut().insert(key.clone(), b);
                    },
                    |_, _, _, _| {},
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn empty(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .size_full()
            .p_8()
            .child(ui::icon("library").size(px(36.)).text_color(tok::text_tertiary()))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(if searching {
                "Nothing matches"
            } else {
                "No recordings yet"
            }))
            .child(
                div()
                    .max_w(px(380.))
                    .text_center()
                    .text_color(tok::text_secondary())
                    .child(if searching {
                        "Try other words, or another kind."
                    } else {
                        "Recordings, clips and multitrack audio from this workspace appear here as soon as they finish."
                    }),
            )
            .when(!searching, |d| {
                d.child(
                    Button::new("lib-empty-add")
                        .label("Add existing recordings…")
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| this.add_existing(window, cx))),
                )
            })
    }

    fn trash_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let items: Vec<&Item> = self.confirm_trash.iter().filter_map(|(p, id)| self.indexes.get(p)?.get(*id)).collect();
        let item = *items.first()?;
        let files: usize = items.iter().map(|i| i.files.iter().filter(|f| f.path.exists()).count()).sum();
        // (a recording with its parts: both go)
        let with_parts = items.len() == 1 && item.kind == Kind::StudioTake;
        let video = item.videos().any(|f| f.path.exists());
        let title = if items.len() == 1 { format!("Move “{}” to the {}?", item.title, trash_name()) } else { format!("Move {} items to the {}?", items.len(), trash_name()) };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w(px(400.))
                        .p_4()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(div().text_color(tok::text_secondary()).child(format!(
                            "Its {} go to the {}, where you can put {} back. It leaves the Library.",
                            match files {
                                _ if with_parts && video => "video and its parts".to_string(),
                                _ if with_parts => "parts".to_string(),
                                1 => "file".to_string(),
                                n => format!("{n} files"),
                            },
                            trash_name(),
                            if files == 1 && !with_parts { "it" } else { "them" },
                        )))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(Button::new("lib-trash-cancel").label("Cancel").small().ghost().on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_trash.clear();
                                        cx.notify();
                                    },
                                )))
                                .child(
                                    Button::new("lib-trash-ok")
                                        .label(format!("Move to {}", trash_name()))
                                        .small()
                                        .danger()
                                        .on_click(cx.listener(|this, _, _, cx| this.trash(cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn player(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.playing.as_ref()?;
        let (playing, time_ms, duration_ms) = p.status();
        let fraction = if duration_ms > 0 { (time_ms as f32 / duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
        let bar = p.bar.clone();
        // the picture: a file's straight from its player; a take's as the Editor draws it
        let (picture, sound_only, note): (Option<AnyElement>, bool, Option<SharedString>) = match &p.source {
            Source::File { player, preview } => {
                // the preview follows the picture's shape
                let (w, h) = player.size();
                if w > 0 && h > 0 {
                    let scale = (1280.0 / w as f32).min(720.0 / h as f32).min(1.0);
                    preview.set_size(Some(((w as f32 * scale) as u32, (h as f32 * scale) as u32)));
                }
                #[cfg(target_os = "macos")]
                let frame = player.frame();
                // (Windows: the player's picture read back for GPUI to draw)
                #[cfg(windows)]
                let frame = player.frame().and_then(|b| lightair_preview::frame_of_buffer(&b));
                #[cfg(not(any(target_os = "macos", windows)))]
                let frame = preview.latest_frame();
                let sound_only = w == 0 || h == 0;
                let picture = frame
                    .filter(|_| !sound_only)
                    .map(|f| crate::frame_view::frame(f).absolute().size_full().object_fit(ObjectFit::Contain).into_any_element());
                (picture, sound_only, None)
            }
            Source::Take(t) => {
                let note = match t.failed() {
                    true => Some("Its files couldn't be read (moved? Locate them).".into()),
                    false => t.hidden(),
                };
                (t.element(), false, note)
            }
        };
        let status = (time_ms, duration_ms);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .child(
                    div()
                        .id("lib-player")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w(px(880.))
                        .p_3()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(p.title.clone()))
                                .child(ui::icon_button("lib-player-close", "x", tok::text_secondary()).on_click(cx.listener(
                                    |this, _, _, cx| this.close_player(cx),
                                ))),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(480.))
                                .rounded(px(8.))
                                .overflow_hidden()
                                .bg(rgb(0x000000))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(sound_only, |d| d.child(ui::icon("audio-lines").size(px(40.)).text_color(tok::text_tertiary())))
                                .children(picture)
                                .when_some(note, |d, n| {
                                    // (over the picture, where there is one)
                                    let n = div().relative().px_3().py_1p5().rounded(px(8.)).bg(tok::bg_panel()).child(n);
                                    d.child(n.max_w(px(560.)).text_size(px(12.)).text_color(tok::text()))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    ui::icon_button("lib-player-play", if playing { "pause" } else { "play" }, tok::text())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(p) = &mut this.playing {
                                                p.toggle();
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("lib-player-bar")
                                        .relative()
                                        .flex_1()
                                        .h(px(16.))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .child(
                                            canvas(move |b, _, _| *bar.borrow_mut() = Some(b), |_, _, _, _| {})
                                                .absolute()
                                                .size_full(),
                                        )
                                        .child(
                                            div()
                                                .relative()
                                                .w_full()
                                                .h(px(4.))
                                                .rounded_full()
                                                .bg(tok::bg_raised())
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .top_0()
                                                        .h_full()
                                                        .w(relative(fraction))
                                                        .rounded_full()
                                                        .bg(tok::accent_primary()),
                                                ),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                                let Some(p) = &mut this.playing else { return };
                                                let Some(b) = *p.bar.borrow() else { return };
                                                let x = f32::from(ev.position.x - b.origin.x) / f32::from(b.size.width).max(1.0);
                                                let d = p.status().2;
                                                p.seek((x.clamp(0.0, 1.0) * d as f32) as u64);
                                                cx.notify();
                                            }),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_family(crate::ui::MONO)
                                        .text_color(tok::text_secondary())
                                        .child(format!(
                                            "{} / {}",
                                            duration_label(status.0),
                                            duration_label(status.1)
                                        )),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// What the OS calls its bin.
fn trash_name() -> &'static str {
    if cfg!(windows) { "Recycle Bin" } else { "Trash" }
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // the cards drawn this time say where they are; where they were last time says which are far
        // out of sight now
        let were = std::mem::take(&mut *self.card_bounds.borrow_mut());
        let height = window.viewport_size().height;
        if self.seen_version != Some(self.studio.read(cx).library_version) {
            self.reload_later(cx);
        }
        // a player draws on its own clock: drawn each frame while it plays (or a moment after a
        // change), not while it's paused
        if self.playing.as_mut().is_some_and(Playing::moving) {
            window.request_animation_frame();
        }
        // the selection bar and the note bar reveal their height as they come and go
        let now = std::time::Instant::now();
        let picked_bar = {
            let n = self.picked.len();
            let open = if n >= 2 { 1.0 } else { 0.0 };
            let shown = self.bars.0.toward(open, now);
            if self.bars.0.moving(now) {
                self.moving.set(true);
            }
            let bar = if shown > 0.0 { self.picked_bar(cx) } else { None };
            bar.map(|bar| reveal(shown, PICKED_BAR_H, bar))
        };
        let note_bar = {
            if self.note.is_some() {
                self.last_note = self.note.clone();
            }
            let shown = self.bars.1.toward(if self.note.is_some() { 1.0 } else { 0.0 }, now);
            if self.bars.1.moving(now) {
                self.moving.set(true);
            }
            let note = self.last_note.clone().filter(|_| shown > 0.0);
            note.map(|note| {
                let bar = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .border_t_1()
                    .border_color(tok::border())
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(div().flex_1().min_w_0().truncate().child(note))
                    .child(ui::icon_button("lib-note-close", "x", tok::text_tertiary()).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.note = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element();
                reveal(shown, NOTE_BAR_H, bar)
            })
        };
        let shown = self.shown_now(cx);
        let searching = !self.search.read(cx).value().is_empty() || self.kind.is_some();
        let title = match &self.selected {
            None => "All recordings".to_string(),
            Some(dir) => self.workspaces.iter().find(|p| &p.dir == dir).map(|p| p.name.clone()).unwrap_or_default(),
        };
        let size = match &self.selected {
            None => self.sizes.values().sum(),
            Some(d) => self.sizes.get(d).copied().unwrap_or(0),
        };

        // cards, under their day
        let mut body = div().flex().flex_col().gap_4().p_4();
        let mut day = String::new();
        let mut row: Vec<AnyElement> = Vec::new();
        for (n, (dir, item)) in shown.iter().enumerate() {
            let d = day_label(item.started_ms);
            if d != day {
                if !row.is_empty() {
                    body = body.child(div().flex().flex_wrap().gap_3().children(std::mem::take(&mut row)));
                }
                body = body.child(
                    div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_secondary()).child(d.clone()),
                );
                day = d;
            }
            // (a card far out of sight is an empty box of its size: with hundreds of them, building them
            // all made each frame of a scroll twice as long as it may be)
            let was = were.get(&(dir.clone(), item.id));
            row.push(match was {
                Some(b) if b.bottom() < -height || b.top() > height * 2. => self.far_card(dir, item.id, b.size, height),
                None if n >= NEW_CARDS => self.far_card(dir, item.id, gpui_kit::size(px(240.), px(CARD_H)), height),
                _ => self.card(dir, item, n, cx),
            });
        }
        if !row.is_empty() {
            body = body.child(div().flex().flex_wrap().gap_3().children(row));
        }

        div()
            .relative()
            .flex()
            .size_full()
            .bg(tok::bg_page())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    if this.playing.is_some() {
                        this.close_player(cx);
                    } else if !this.picked.is_empty() && this.confirm_trash.is_empty() {
                        this.picked.clear();
                        cx.notify();
                    } else if !std::mem::take(&mut this.confirm_trash).is_empty() {
                        cx.notify();
                    }
                } else if ev.keystroke.key == "space"
                    && let Some(p) = &mut this.playing
                {
                    p.toggle();
                    cx.notify();
                }
            }))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .px_4()
                            .pt_3()
                            .pb_2()
                            .border_b_1()
                            .border_color(tok::border())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
                                    .when(size > 0, |d| d.child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child(bytes_label(size))))
                                    .child(div().flex_1())
                                    .child(div().w(px(280.)).child(TextInput::new(&self.search).small())),
                            )
                            .child(self.filters(cx)),
                    )
                    .children(picked_bar)
                    .child({
                        let bounds = self.body_bounds.clone();
                        div()
                            .id("lib-body")
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .scroll_y("lib-body")
                            .child(canvas(move |b, _, _| *bounds.borrow_mut() = Some(b), |_, _, _, _| {}).absolute().size_full())
                            .map(|d| {
                                let grid = if shown.is_empty() {
                                    div().child(self.empty(searching, cx))
                                } else {
                                    div().child(body)
                                };
                                d.child(grid)
                            })
                            .children(self.marquee_overlay())
                            // the space between cards: a box to pick with
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                this.begin_marquee(ev.position, ev.modifiers);
                                cx.notify();
                            }))
                            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                if this.marquee.is_some() {
                                    this.marquee_to(ev.position, cx);
                                }
                            }))
                            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_marquee(cx)))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_marquee(cx)))
                    })
                    .children(note_bar),
            )
            .children(self.trash_dialog(cx))
            .children(self.player(cx))
            .child(ui::motion::ticking(self.moving.take()))
    }
}

/// Cards drawn at once when it isn't known yet where they go; the rest once they're near.
const NEW_CARDS: usize = 40;
/// About how tall a card is, until it's drawn.
const CARD_H: f32 = 205.;
/// The selection bar's and the note bar's heights (what they are when fully shown).
const PICKED_BAR_H: f32 = 37.;
const NOTE_BAR_H: f32 = 34.;

/// `bar` (`full` tall when shown) shown `shown` of the way: its height grows or shrinks, clipped.
fn reveal(shown: f32, full: f32, bar: AnyElement) -> Div {
    div()
        .flex_none()
        .h(px(full * shown))
        .overflow_hidden()
        .child(div().h(px(full)).flex().flex_col().justify_center().child(bar))
}

/// What Lightair Editor has checked out in a workspace: item id → the device's name, those seen
/// in the last 7 days (`checkouts.json`, written by shell/editor_sync.rs).
fn checkouts(workspace: &Path) -> HashMap<String, String> {
    let all: HashMap<String, serde_json::Value> =
        std::fs::read(workspace.join("checkouts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let week = 7 * 24 * 3600 * 1000;
    all.into_iter()
        .filter(|(_, v)| v["seen_ms"].as_i64().unwrap_or(0) > now - week)
        .filter_map(|(k, v)| Some((k, v["device_name"].as_str()?.to_owned())))
        .collect()
}
