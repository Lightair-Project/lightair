//! Compositions in the Editor's window (docs/plans/editor-compositions-design.md): what the
//! screens share (the state they keep, a composition's facts read off the window's thread, the
//! value controls for each kind of variable, opening a file at a line) and the composition
//! clip's inspector (screen 1) and its marks on the timeline (screen 7). The Variables panel,
//! Export's Batch tab, the Blocks panel, the inner lanes and New project are beside it
//! (`variables_panel`, `batch`, `blocks_panel`, `lanes`, `new_sheet`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use lightair_compose::composition as comp;
use lightair_render::sequence::{Clip, Variable, VariableKind};
use serde_json::Value;

use super::*;

/// How the shell brings one of the Editor's panels forward (by its saved name).
pub type ShowPane = Rc<dyn Fn(&'static str, &mut App)>;

/// Where a value typed or picked goes.
pub(super) type SetValue = Rc<dyn Fn(&mut EditSession, Value, &mut Context<EditSession>)>;

/// A composition's facts, read from its folder off the window's thread: its lint problems and
/// its timed elements (the inner lanes).
#[derive(Clone, Default)]
pub(super) struct Facts {
    pub hash: String,
    pub problems: Vec<comp::Problem>,
    pub elements: Vec<comp::Element>,
    /// The page can't be read (the timeline isn't known).
    pub error: Option<String>,
}

/// What the compositions' background work sends back.
pub(super) enum CompDone {
    /// A composition medium's facts, for its hash.
    Facts(Id, Facts),
    /// A block's poster made (its folder, the picture, how many variables it has).
    Poster(PathBuf, Option<PathBuf>, usize),
    /// A template's poster made.
    TemplatePoster(String, Option<PathBuf>),
    /// The batch export's news.
    Batch(super::batch::BatchMsg),
    /// The batch preview's picture (for a row).
    Preview(usize, Option<Arc<RenderImage>>),
    /// Each composition clip's share of frames ready in the preview cache (what it was worked
    /// out for).
    Ready(ReadyFor, HashMap<Id, f32>),
    /// The person's own compositions found (the Blocks panel's Installed).
    Installed(Vec<super::compositions::Block>),
}

/// What the frames-ready shares were worked out for: the canvas, the project's revision and the
/// Variables panel's previewed row.
pub(super) type ReadyFor = (Id, u64, Option<usize>);

/// The canvas's "Rendering…" line stays this long after the player last waited (playing, it
/// waits frame after frame: the line doesn't blink between them).
const RENDERING_LINGERS: std::time::Duration = std::time::Duration::from_millis(250);
/// The frames-ready shares are worked out at most this often while frames arrive.
const READY_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// The compositions' state in the window (none of it is the project's).
#[derive(Default)]
pub(super) struct CompUi {
    /// Facts by composition medium, and those being read.
    pub facts: HashMap<Id, Facts>,
    reading: HashSet<(Id, String)>,
    /// Composition clips shown with their inner lanes.
    pub expanded: HashSet<Id>,
    /// Each track's lanes' height, easing as clips open and close.
    pub lanes_h: std::cell::RefCell<ui::motion::EasedMap<Id>>,
    /// An inner clip being dragged, the one picked, and where dropped ones stay until the file
    /// is read again.
    pub inner: Option<super::lanes::InnerDrag>,
    pub inner_picked: Option<(Id, String)>,
    pub inner_held: HashMap<(Id, String), (f64, f64)>,
    /// Compositions being baked (asked for here), and those whose last bake failed (why).
    pub baking: HashSet<Id>,
    pub bake_failed: HashMap<Id, String>,
    /// Text fields by key (made where there's a window), and the subscriptions keeping them.
    pub inputs: HashMap<String, Entity<InputState>>,
    subs: Vec<Subscription>,
    /// The colour field whose swatches are open.
    pub colour_open: Option<String>,
    /// Every problem shown, not only the first eight.
    pub problems_all: bool,
    pub vars: super::variables_panel::VarsState,
    pub batch: super::batch::BatchState,
    pub blocks: super::blocks_panel::BlocksState,
    pub sheet: Option<super::new_sheet::NewSheet>,
    pub template_naming: Option<Entity<InputState>>,
    /// The shell's way to bring one of the Editor's panels forward (by its saved name).
    pub show_pane: Option<ShowPane>,
    /// The composition (a medium) the player is waiting for a frame of, and when it last
    /// stopped waiting (the line goes a moment later).
    pub rendering: Option<Id>,
    rendering_ended: Option<std::time::Instant>,
    /// Each composition clip's share of frames ready (the canvas shown), what it was worked out
    /// for, when it was last asked for, whether it's being worked out, whether frames came since.
    pub ready: HashMap<Id, f32>,
    ready_for: Option<ReadyFor>,
    ready_asked: Option<std::time::Instant>,
    ready_busy: bool,
    ready_dirty: bool,
}

/// A kind's icon (Lucide).
pub(super) fn kind_icon(k: VariableKind) -> &'static str {
    match k {
        VariableKind::Text => "type",
        VariableKind::Number => "hash",
        VariableKind::Colour => "palette",
        VariableKind::Media => "image",
        VariableKind::Toggle => "toggle-right",
        VariableKind::Choice => "list",
    }
}

/// A kind's name, as the menus say it.
pub(super) fn kind_name(k: VariableKind) -> &'static str {
    match k {
        VariableKind::Text => "Text",
        VariableKind::Number => "Number",
        VariableKind::Colour => "Colour",
        VariableKind::Media => "Media",
        VariableKind::Toggle => "On/off",
        VariableKind::Choice => "Choice",
    }
}

pub(super) const KINDS: [VariableKind; 6] = [
    VariableKind::Text,
    VariableKind::Number,
    VariableKind::Colour,
    VariableKind::Media,
    VariableKind::Toggle,
    VariableKind::Choice,
];

/// What a variable is called on screen.
pub(super) fn label_of(v: &Variable) -> String {
    if v.label.trim().is_empty() { v.name.clone() } else { v.label.clone() }
}

/// A new variable's value: empty text, 0, white, none, off, the first choice.
pub(super) fn default_for(k: VariableKind, choices: &[String]) -> Value {
    match k {
        VariableKind::Text => Value::String(String::new()),
        VariableKind::Number => serde_json::json!(0),
        VariableKind::Colour => Value::String("#FFFFFF".into()),
        VariableKind::Media => Value::Null,
        VariableKind::Toggle => Value::Bool(false),
        VariableKind::Choice => choices.first().map_or(Value::Null, |c| Value::String(c.clone())),
    }
}

/// A value as a short line (a menu's "Project value: …", a mixed value).
pub(super) fn value_line(v: &Value, k: VariableKind, media: &[Media]) -> String {
    match k {
        VariableKind::Toggle => if v.as_bool().unwrap_or(false) { "on" } else { "off" }.into(),
        VariableKind::Colour => hex_of(v),
        VariableKind::Media => media_name(v, media).unwrap_or_else(|| "none".into()),
        _ => {
            let t = lightair_render::variables::text_of(v);
            if t.is_empty() { "empty".into() } else { t }
        }
    }
}

/// "#F5B841" for a colour value (white when it isn't one).
pub(super) fn hex_of(v: &Value) -> String {
    let c = lightair_render::variables::colour_of(v).map_or(0xFFFFFF, |c| c.0);
    format!("#{c:06X}")
}

/// A media value's name: the project's medium it names, or its file's name.
pub(super) fn media_name(v: &Value, media: &[Media]) -> Option<String> {
    let s = v.as_str()?;
    if let Some(m) = media.iter().find(|m| m.id.to_string() == s) {
        return Some(m.name.clone());
    }
    std::path::Path::new(s).file_name().map(|n| n.to_string_lossy().into_owned())
}

/// A media value's picture (an image's own file).
fn media_thumb(v: &Value, media: &[Media]) -> Option<PathBuf> {
    let s = v.as_str()?;
    match media.iter().find(|m| m.id.to_string() == s) {
        Some(m) => (m.kind == MediaKind::Image).then(|| m.path.clone()),
        None => {
            let p = PathBuf::from(s);
            let still = p
                .extension()
                .is_some_and(|e| ["png", "jpg", "jpeg", "gif", "webp"].iter().any(|x| e.eq_ignore_ascii_case(x)));
            (still && p.is_file()).then_some(p)
        }
    }
}

/// A file opened at a line in the person's code editor (VS Code, Cursor, Zed or Sublime Text,
/// where one is installed), else in the system's app for it.
pub(super) fn open_at_line(file: &std::path::Path, line: usize) {
    let at = format!("{}:{}", file.display(), line.max(1));
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let tries: [(&str, PathBuf, bool); 6] = [
        ("code", PathBuf::from("/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"), true),
        ("code", home.join("Applications/Visual Studio Code.app/Contents/Resources/app/bin/code"), true),
        ("cursor", PathBuf::from("/Applications/Cursor.app/Contents/Resources/app/bin/cursor"), true),
        ("zed", PathBuf::from("/Applications/Zed.app/Contents/MacOS/cli"), false),
        ("subl", PathBuf::from("/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl"), false),
        ("code", PathBuf::from("/usr/local/bin/code"), true),
    ];
    for (_, bin, goto) in tries {
        if bin.is_file() {
            let mut c = std::process::Command::new(&bin);
            if goto {
                c.arg("-g");
            }
            if c.arg(&at).spawn().is_ok() {
                return;
            }
        }
    }
    // no code editor found: the system's app for it
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(opener).arg(file).spawn();
}

/// The composition medium's page file.
pub(super) fn index_of(m: &Media) -> PathBuf {
    m.path.join(m.composition.as_ref().map_or("index.html", |c| c.index.as_str()))
}

/// "1920×1080 · 30 fps · 0:06".
pub(super) fn facts_line(m: &Media) -> String {
    let fps = m.composition.as_ref().map_or((30, 1), |c| c.fps);
    let rate = fps_label(fps.0 as f64 / fps.1.max(1) as f64);
    format!("{}×{} · {rate} fps · {}", m.width, m.height, short_len(m.duration_ms))
}

/// "0:06", "1:12".
pub(super) fn short_len(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The colours a colour field offers at a click.
const SWATCHES: [u32; 14] = [
    0xFFFFFF, 0x0A0A0A, 0x71717A, 0xF5B841, 0xF97316, 0xEF4444, 0xEC4899, 0xA855F7, 0x6366F1, 0x3B82F6, 0x7DD3FC,
    0x22C55E, 0x84CC16, 0x14B8A6,
];

impl EditSession {
    // ------------------------------------------------------------ background work

    /// The compositions' background work, back.
    pub(super) fn take_comp(&mut self, done: CompDone, cx: &mut Context<Self>) {
        match done {
            CompDone::Facts(id, f) => {
                self.comp.reading.retain(|(m, _)| *m != id);
                // a dropped inner clip stays where it was put until the file says where it is
                self.comp.inner_held.retain(|(m, _), _| *m != id);
                self.comp.facts.insert(id, f);
            }
            CompDone::Poster(folder, p, n) => self.comp.blocks.poster_made(folder, p, n),
            CompDone::TemplatePoster(id, p) => {
                if let Some(s) = &mut self.comp.sheet {
                    s.posters.insert(id, p);
                }
            }
            CompDone::Batch(m) => self.take_batch(m, cx),
            CompDone::Preview(row, img) => {
                if let Some(old) = self.comp.batch.take_preview(row, img) {
                    cx.drop_image(old, None);
                }
            }
            CompDone::Installed(found) => {
                self.comp.blocks.installed = found;
            }
            CompDone::Ready(key, shares) => {
                self.comp.ready_busy = false;
                let same = self.comp.ready == shares;
                self.comp.ready = shares;
                self.comp.ready_for = Some(key);
                if same {
                    return;
                }
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------ rendering state

    /// The player started (`Some`) or stopped waiting for a composition's frame: whether the
    /// canvas's line changes now.
    pub(super) fn comp_rendering(&mut self, m: Option<Id>) -> bool {
        match m {
            Some(_) => {
                self.comp.rendering_ended = None;
                let changed = self.comp.rendering != m;
                self.comp.rendering = m;
                changed
            }
            None => {
                // frames came: the bars are worked out again, the line goes a moment later
                self.comp.ready_dirty = true;
                if self.comp.rendering.is_some() {
                    self.comp.rendering_ended.get_or_insert_with(std::time::Instant::now);
                }
                false
            }
        }
    }

    /// Called with the window's background work (every 30 ms): the "Rendering…" line taken away
    /// once the player has stopped waiting a moment; the frames-ready shares worked out again
    /// (off the window's thread) when the canvas, the project or the previewed row changed, or
    /// frames came, at most ten times a second. Whether the window needs drawing.
    pub(super) fn want_ready(&mut self) -> bool {
        let mut changed = false;
        if self.comp.rendering_ended.is_some_and(|t| t.elapsed() >= RENDERING_LINGERS) {
            self.comp.rendering_ended = None;
            self.comp.rendering = None;
            changed = true;
        }
        if self.comp.ready_busy || self.project.is_none() {
            return changed;
        }
        let key: ReadyFor = (self.canvas, self.revision, self.comp.vars.preview.as_ref().map(|p| p.at));
        if self.comp.ready_for == Some(key) && !self.comp.ready_dirty {
            return changed;
        }
        if self.comp.ready_asked.is_some_and(|t| t.elapsed() < READY_EVERY) {
            return changed;
        }
        let Some(source) = compositions::chromium() else { return changed };
        self.comp.ready_dirty = false;
        self.comp.ready_asked = Some(std::time::Instant::now());
        let jobs = self.ready_jobs();
        if jobs.is_empty() {
            self.comp.ready_for = Some(key);
            if !self.comp.ready.is_empty() {
                self.comp.ready.clear();
                changed = true;
            }
            return changed;
        }
        self.comp.ready_busy = true;
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("composition-ready".into())
            .spawn(move || {
                let shares = jobs
                    .into_iter()
                    .map(|(clip, m, values, times)| (clip, source.ready(&m, &values, &times)))
                    .collect();
                let _ = tx.send(Done::Comp(CompDone::Ready(key, shares)));
            })
            .ok();
        changed
    }

    /// Each composition clip on the canvas shown, with its medium, its values (the previewed
    /// row's when there is one) and the composition times the player asks for as it plays it.
    fn ready_jobs(&self) -> Vec<(Id, Media, lightair_render::variables::Values, Vec<f64>)> {
        let (Some(seq), Some(p)) = (self.seq(), self.project.as_ref()) else { return Vec::new() };
        let project = self.shown_values();
        let step = 1000.0 / seq.fps.max(1.0);
        let mut out = Vec::new();
        for c in seq.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter()) {
            let Some(m) = p.media(c.media).filter(|m| m.kind == MediaKind::Composition) else { continue };
            let mut values = lightair_render::variables::composition_values(m, c, &project);
            for (path, var) in &c.bind {
                if let Some(name) = path.strip_prefix("values.")
                    && let Some(v) = project.get(var)
                {
                    values.insert(name.to_string(), v.clone());
                }
            }
            // the player's frames: floor(i × 1000 / fps) ms, as the clip's own time
            let (start, end) = (c.start_ms, c.end_ms());
            let mut times = Vec::new();
            let mut i = (start as f64 / step).ceil() as u64;
            loop {
                let t = (i as f64 * step) as u64;
                if t >= end {
                    break;
                }
                let rel = (t - start) as f64;
                times.push(((c.in_ms as f64 + c.advance(rel)) / 1000.0).min(c.out_ms as f64 / 1000.0));
                i += 1;
            }
            // a long clip: an even sample of its frames (a stat each)
            if times.len() > 2000 {
                let k = times.len().div_ceil(2000);
                times = times.into_iter().step_by(k).collect();
            }
            out.push((c.id, m.clone(), values, times));
        }
        out
    }

    /// The frames-ready bar along a composition clip's foot (black at 35 %, filled white for the
    /// share ready): only while some aren't.
    pub(super) fn comp_ready_bar(&self, clip: Id) -> Option<AnyElement> {
        let share = *self.comp.ready.get(&clip)?;
        if share >= 0.999 {
            return None;
        }
        // (its fill eases toward each new share)
        let now = std::time::Instant::now();
        let eased = ui::motion::remembered(&ElementId::Name(format!("comp-ready-{clip}").into()), share, now);
        let (fill, moving) = (eased.value(now).clamp(0.0, 1.0), eased.moving(now));
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(3.))
                .bg(rgba(0x00000059))
                .child(div().h_full().w(relative(fill)).bg(rgba(0xFFFFFFD9)))
                .child(ui::motion::ticking(moving))
                .into_any_element(),
        )
    }

    /// The canvas's line while the player waits for a composition's frame: a 40×3 bar (the
    /// share of the clip's frames ready) and "Rendering <clip>", at the well's bottom left.
    pub(super) fn comp_rendering_line(&self) -> Option<AnyElement> {
        let media = self.comp.rendering?;
        let m = self.medium(media)?;
        let seq = self.seq()?;
        let at = self.playhead;
        let clips: Vec<&Clip> = seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.media == media).collect();
        let clip = clips.iter().find(|c| c.start_ms <= at && at < c.end_ms()).or(clips.first()).copied();
        // its name, and the first words it's filled with ("Lower third · Ana")
        let words = clip.and_then(|c| {
            let values = self.comp_values(c, m);
            let info = m.composition.as_ref()?;
            info.variables
                .iter()
                .filter(|v| v.kind == VariableKind::Text)
                .find_map(|v| values.get(&v.name).map(lightair_render::variables::text_of))
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
        });
        let name = match words {
            Some(w) => format!("{} · {w}", m.name),
            None => m.name.clone(),
        };
        let share = clip.and_then(|c| self.comp.ready.get(&c.id).copied()).unwrap_or(0.0);
        let now = std::time::Instant::now();
        let fill = ui::motion::remembered(&ElementId::Name("comp-rendering-fill".into()), share.clamp(0.0, 1.0), now);
        Some(
            div()
                .absolute()
                .left(px(8.))
                .bottom(px(8.))
                .max_w(px(320.))
                .h(px(20.))
                .px(px(7.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(4.))
                .bg(rgba(0x000000A6))
                .child(
                    div()
                        .flex_none()
                        .w(px(40.))
                        .h(px(3.))
                        .rounded(px(1.5))
                        .overflow_hidden()
                        .bg(rgba(0xFFFFFF33))
                        .child(div().h_full().w(relative(fill.value(now))).bg(rgba(0xFFFFFFD9))),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(0xD4D4D8))
                        .child(format!("Rendering {name}")),
                )
                .child(ui::motion::ticking(fill.moving(now)))
                .into_any_element(),
        )
    }

    /// Reads each composition's facts that aren't known for its files as they are now (off the
    /// window's thread; once per hash).
    pub(super) fn want_comp_facts(&mut self) {
        let Some(p) = self.project.as_ref() else { return };
        let wanted: Vec<(Id, String, PathBuf)> = p
            .media
            .iter()
            .filter(|m| m.kind == MediaKind::Composition)
            .filter_map(|m| {
                let hash = m.composition.as_ref().map(|c| c.hash.clone()).unwrap_or_default();
                let known = self.comp.facts.get(&m.id).is_some_and(|f| f.hash == hash);
                (!known && !self.comp.reading.contains(&(m.id, hash.clone()))).then(|| (m.id, hash, index_of(m)))
            })
            .collect();
        for (id, hash, index) in wanted {
            self.comp.reading.insert((id, hash.clone()));
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let mut f = Facts { hash, ..Facts::default() };
                // a widget from a raw take: its page isn't written as a composition; what can be
                // wrong is its recorded data
                if let Some(folder) = index.parent().filter(|d| d.join(lightair_widgets::take::FILE).is_file()) {
                    (f.error, f.problems) = recorded_widget_trouble(folder);
                    let _ = tx.send(Done::Comp(CompDone::Facts(id, f)));
                    return;
                }
                match comp::open(&index) {
                    Ok(c) => f.elements = c.elements,
                    Err(e) => f.error = Some(e.to_string()),
                }
                f.problems = comp::lint_path(&index).unwrap_or_else(|e| {
                    vec![comp::Problem {
                        severity: comp::Severity::Error,
                        rule: "unreadable",
                        message: e.to_string(),
                        line: 0,
                        element: None,
                        file: None,
                    }]
                });
                // errors first, then warnings, each in the file's order
                f.problems.sort_by_key(|p| (p.severity, p.line));
                let _ = tx.send(Done::Comp(CompDone::Facts(id, f)));
            });
        }
    }

    // ------------------------------------------------------------ text fields

    /// Keeps the text field `key` made and showing `value` (unless it's being typed in); what's
    /// typed goes to `set` as it's typed, one undo step until the field is left.
    pub(super) fn want_text(
        &mut self,
        key: &str,
        value: &str,
        placeholder: &'static str,
        set: SetValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(input) = self.comp.inputs.get(key) {
            let focused = input.read(cx).focus_handle(cx).is_focused(window);
            if !focused && input.read(cx).value() != value {
                let (input, value) = (input.clone(), value.to_string());
                input.update(cx, |s, cx| s.set_value(value, window, cx));
            }
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |s, cx| s.set_value(value.to_string(), window, cx));
        // (the project's and its clips' values are undone; the sheets' own fields aren't)
        let undoable = key.starts_with("pv-") || key.starts_with("cv-");
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                // typing a value is one undo step, kept until the field is left
                if undoable && this.field_before.is_none() {
                    this.field_before = this.version();
                }
                set(this, Value::String(text), cx);
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur if undoable => {
                <EditSession as crate::number_field::Host>::end_gesture(this, cx);
            }
            _ => {}
        });
        self.comp.subs.push(sub);
        self.comp.inputs.insert(key.to_string(), input);
    }

    /// The text fields the picked composition clip's inspector shows, kept in step.
    pub(super) fn sync_comp_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((c, m)) = self.picked_composition() else { return };
        let values = self.comp_values(&c, &m);
        for v in m.composition.iter().flat_map(|i| i.variables.iter()) {
            let bound = c.bind.contains_key(&format!("values.{}", v.name));
            if bound {
                continue;
            }
            let key = format!("cv-{}-{}", c.id, v.name);
            let now = values.get(&v.name).map(lightair_render::variables::text_of).unwrap_or_default();
            match v.kind {
                VariableKind::Text => {
                    let set = clip_setter(c.id, v.name.clone());
                    self.want_text(&key, &now, "Empty", set, window, cx);
                }
                VariableKind::Colour if self.comp.colour_open.as_deref() == Some(key.as_str()) => {
                    let set = clip_setter(c.id, v.name.clone());
                    let hex = values.get(&v.name).map(hex_of).unwrap_or_else(|| "#FFFFFF".into());
                    self.want_text(&format!("{key}-hex"), &hex, "#RRGGBB", hex_setter(set), window, cx);
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ the picked composition

    /// The picked clip and its medium, when it's a composition clip.
    pub(super) fn picked_composition(&self) -> Option<(Clip, Media)> {
        let c = self.selected.and_then(|id| self.seq()?.clip(id)).cloned()?;
        let m = self.medium(c.media).filter(|m| m.kind == MediaKind::Composition).cloned()?;
        Some((c, m))
    }

    /// A composition clip's values now: its own, over the project's, over the composition's
    /// defaults (its bindings filled in).
    pub(super) fn comp_values(&self, c: &Clip, m: &Media) -> lightair_render::variables::Values {
        let Some(p) = self.project.as_ref() else { return Default::default() };
        let project = lightair_render::variables::values_of(&p.variables, &p.values);
        let mut out = lightair_render::variables::composition_values(m, c, &project);
        for (path, var) in &c.bind {
            if let Some(name) = path.strip_prefix("values.")
                && let Some(v) = project.get(var)
            {
                out.insert(name.to_string(), v.clone());
            }
        }
        out
    }

    // ------------------------------------------------------------ the value controls

    /// The control for a value of `v`'s kind, at most `width` wide (a field's own key, the value
    /// now, where a change goes). `mixed`: the clips picked disagree.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn value_control(
        &self,
        key: &str,
        v: &Variable,
        value: Option<&Value>,
        width: Option<f32>,
        set: SetValue,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let media: &[Media] = self.project.as_ref().map_or(&[], |p| &p.media);
        let value = value.cloned().unwrap_or(Value::Null);
        let id = SharedString::from(key.to_string());
        match v.kind {
            VariableKind::Text => match self.comp.inputs.get(key) {
                Some(input) => div()
                    .when_some(width, |d, w| d.w(px(w)))
                    .when(width.is_none(), |d| d.flex_1())
                    .min_w_0()
                    .child(TextInput::new(input).small())
                    .into_any_element(),
                // (made at the next draw: the words meanwhile)
                None => div()
                    .when_some(width, |d, w| d.w(px(w)))
                    .when(width.is_none(), |d| d.flex_1())
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .text_size(px(12.))
                    .min_w_0()
                    .child(div().truncate().child(lightair_render::variables::text_of(&value)))
                    .into_any_element(),
            },
            VariableKind::Number => {
                let n = lightair_render::variables::number_of(&value).unwrap_or(0.0);
                let whole = n.fract().abs() < 1e-6;
                let text = if whole { format!("{}", n as i64) } else { format!("{n:.2}") };
                let set = set.clone();
                let field = crate::number_field::Field {
                    key: id,
                    label: div().into_any_element(),
                    value: n,
                    text,
                    step: if n.abs() >= 100.0 { 1.0 } else { 0.1 },
                    snap: if whole { 1.0 } else { 0.0 },
                    reset: v.default.as_f64().map(|d| d as f32),
                    apply: Rc::new(move |this: &mut EditSession, x: f32, cx: &mut Context<EditSession>| {
                        let val = if x.fract().abs() < 1e-6 {
                            serde_json::json!(x as i64)
                        } else {
                            serde_json::json!((x * 1000.0).round() / 1000.0)
                        };
                        set(this, val, cx)
                    }),
                };
                div()
                    .w(px(64.))
                    .flex_none()
                    .font_family(ui::MONO)
                    .child(crate::number_field::field(&self.number_fields, field, cx))
                    .into_any_element()
            }
            VariableKind::Colour => {
                let hex = hex_of(&value);
                let c = lightair_render::variables::colour_of(&value).map_or(0xFFFFFF, |c| c.0);
                let open_key = key.to_string();
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(20.))
                            .flex_none()
                            .rounded(px(5.))
                            .bg(rgb(c))
                            .border_1()
                            .border_color(tok::border_strong()),
                    )
                    .child(div().text_size(px(11.5)).font_family(ui::MONO).text_color(tok::text_secondary()).child(hex))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.comp.colour_open = if this.comp.colour_open.as_deref() == Some(open_key.as_str()) {
                            None
                        } else {
                            Some(open_key.clone())
                        };
                        cx.notify();
                    }))
                    .into_any_element()
            }
            VariableKind::Media => {
                let name = media_name(&value, media);
                let thumb = media_thumb(&value, media);
                let choices: Vec<(Id, String)> = media
                    .iter()
                    .filter(|m| matches!(m.kind, MediaKind::Image | MediaKind::Video))
                    .map(|m| (m.id, m.name.clone()))
                    .collect();
                let me = cx.entity().downgrade();
                let current = value.as_str().map(str::to_string);
                Button::new(id)
                    .small()
                    .outline()
                    .when_some(width, |b, w| b.w(px(w)))
                    .when(width.is_none(), |b| b.w_full())
                    .min_w_0()
                    .h(px(28.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .w(px(36.))
                                    .h(px(20.))
                                    .flex_none()
                                    .rounded(px(3.))
                                    .overflow_hidden()
                                    .bg(tok::bg_canvas_well())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .map(|d| match thumb {
                                        Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Cover)),
                                        None => {
                                            d.child(ui::icon("image").size(px(12.)).text_color(tok::text_tertiary()))
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(if name.is_some() { tok::text() } else { tok::text_tertiary() })
                                    .child(name.unwrap_or_else(|| "None".into())),
                            )
                            .child(ui::icon("chevron-down").size(px(12.)).text_color(tok::text_tertiary())),
                    )
                    .dropdown_menu(move |mut menu, _, _| {
                        for (mid, n) in &choices {
                            let (set, me, mid) = (set.clone(), me.clone(), *mid);
                            menu = menu.item(
                                PopupMenuItem::new(n.clone())
                                    .checked(current.as_deref() == Some(mid.to_string().as_str()))
                                    .on_click(move |_, _, cx| {
                                        let set = set.clone();
                                        let _ = me.update(cx, |this, cx| set(this, Value::String(mid.to_string()), cx));
                                    }),
                            );
                        }
                        let (set, me) = (set.clone(), me.clone());
                        menu.separator().item(
                            PopupMenuItem::new("Choose file…").icon(ui::icon("folder-open")).on_click(
                                move |_, _, cx| {
                                    let set = set.clone();
                                    let picked = cx.prompt_for_paths(PathPromptOptions {
                                        files: true,
                                        directories: false,
                                        multiple: false,
                                        prompt: Some("Choose".into()),
                                    });
                                    let me = me.clone();
                                    cx.spawn(async move |cx| {
                                        let Ok(Ok(Some(paths))) = picked.await else { return };
                                        let Some(path) = paths.into_iter().next() else { return };
                                        let _ = me.update(cx, |this, cx| {
                                            set(this, Value::String(path.to_string_lossy().into_owned()), cx)
                                        });
                                    })
                                    .detach();
                                },
                            ),
                        )
                    })
                    .into_any_element()
            }
            VariableKind::Toggle => {
                let on = value
                    .as_bool()
                    .unwrap_or_else(|| lightair_render::variables::number_of(&value).is_some_and(|n| n != 0.0));
                ui::switch(id, on)
                    .on_click(cx.listener(move |this, _, _, cx| set(this, Value::Bool(!on), cx)))
                    .into_any_element()
            }
            VariableKind::Choice => {
                let now = lightair_render::variables::text_of(&value);
                let fits = v.choices.len() <= 3
                    && v.choices.iter().map(|c| c.chars().count()).sum::<usize>() <= 20
                    && width.is_none();
                if fits {
                    let mut row = div()
                        .flex()
                        .flex_1()
                        .gap_0p5()
                        .p_0p5()
                        .rounded(px(7.))
                        .bg(tok::bg_app())
                        .border_1()
                        .border_color(tok::border());
                    for (n, choice) in v.choices.iter().enumerate() {
                        let sel = *choice == now;
                        let (set, choice) = (set.clone(), choice.clone());
                        row = row.child(
                            div()
                                .id(SharedString::from(format!("{key}-{n}")))
                                .flex_1()
                                .h(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.))
                                .text_size(px(12.))
                                .cursor_pointer()
                                .when(sel, |d| {
                                    d.bg(tok::bg_raised())
                                        .text_color(tok::text())
                                        .font_weight(FontWeight::MEDIUM)
                                        .shadow_sm()
                                })
                                .when(!sel, |d| {
                                    d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
                                })
                                .child(choice.clone())
                                .on_click(
                                    cx.listener(move |this, _, _, cx| set(this, Value::String(choice.clone()), cx)),
                                ),
                        );
                    }
                    row.into_any_element()
                } else {
                    let me = cx.entity().downgrade();
                    let choices = v.choices.clone();
                    Button::new(id)
                        .label(if now.is_empty() { "None".to_string() } else { now.clone() })
                        .small()
                        .outline()
                        .when_some(width, |b, w| b.w(px(w)))
                        .min_w_0()
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for c in &choices {
                                let (set, me, c) = (set.clone(), me.clone(), c.clone());
                                menu = menu.item(PopupMenuItem::new(c.clone()).checked(c == now).on_click(
                                    move |_, _, cx| {
                                        let set = set.clone();
                                        let c = c.clone();
                                        let _ = me.update(cx, |this, cx| set(this, Value::String(c), cx));
                                    },
                                ));
                            }
                            menu
                        })
                        .into_any_element()
                }
            }
        }
    }

    /// The swatches under an open colour field, and its hex typed.
    pub(super) fn colour_swatches(
        &self,
        key: &str,
        indent: f32,
        set: SetValue,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.comp.colour_open.as_deref() != Some(key) {
            return None;
        }
        let mut row = div().flex().flex_wrap().gap_1p5();
        for (n, c) in SWATCHES.into_iter().enumerate() {
            let set = set.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("{key}-sw-{n}")))
                    .size(px(20.))
                    .rounded(px(5.))
                    .bg(rgb(c))
                    .border_1()
                    .border_color(tok::border_strong())
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        set(this, Value::String(format!("#{c:06X}")), cx);
                        this.comp.colour_open = None;
                    })),
            );
        }
        let hex = self
            .comp
            .inputs
            .get(&format!("{key}-hex"))
            .map(|i| div().w(px(96.)).font_family(ui::MONO).child(TextInput::new(i).small()));
        Some(div().flex().flex_col().gap_2().pl(px(indent)).pb_1().child(row).children(hex).into_any_element())
    }

    // ------------------------------------------------------------ screen 1: the inspector

    /// The composition clip's inspector: its head (size, rate and length said once), its tabs
    /// (Composition first) and the tab's sections.
    pub(super) fn composition_inspector(
        &self,
        c: &Clip,
        m: &Media,
        body: Div,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement, Div) {
        let mut tabs = vec![
            ("Composition", InspectorTab::Composition),
            ("Transform", InspectorTab::Video),
            ("Animation", InspectorTab::Animation),
        ];
        if c.frame.is_some() {
            tabs.insert(2, ("Frame", InspectorTab::Frame));
        }
        if !c.effects.is_empty() {
            tabs.push(("Effects", InspectorTab::Effects));
        }
        if c.transition.is_some() {
            tabs.push(("Transition", InspectorTab::Transition));
        }
        let tab = if tabs.iter().any(|t| t.1 == self.tab) { self.tab } else { InspectorTab::Composition };
        // several composition clips picked: the head says how many
        let picked: Vec<Id> = self
            .picked
            .iter()
            .copied()
            .filter(|id| {
                self.seq()
                    .and_then(|s| s.clip(*id))
                    .and_then(|c| self.medium(c.media))
                    .is_some_and(|m| m.kind == MediaKind::Composition)
            })
            .collect();
        let head = if picked.len() > 1 {
            self.inspector_head("code", format!("{} clips", picked.len()), "Composition".into())
        } else {
            let name = self.view().map_or_else(|| m.name.clone(), |v| docked::clip_name(&v, c));
            self.inspector_head("code", name, format!("Composition · {}", facts_line(m)))
        };
        let head = match self.cant_read_card(m, cx) {
            Some(card) => div().flex().flex_col().child(head).child(card).into_any_element(),
            None => head,
        };
        let tab_row = self.tab_bar(&tabs, tab, cx);
        let body = match tab {
            InspectorTab::Video => self.crop_section(c, self.transform_section(c, body, cx), cx),
            InspectorTab::Animation => self.animation_section(c, body, cx),
            InspectorTab::Frame => self.frame_section(c, body, cx),
            InspectorTab::Effects => self.effects_section(c, body, cx),
            InspectorTab::Transition => self.transition_section(c, body, cx),
            _ => self.composition_section(c, m, &picked, body, cx),
        };
        (head, tab_row, body)
    }

    /// The Composition tab: problems (while there are some), the variables, the folder and the
    /// bake.
    fn composition_section(&self, c: &Clip, m: &Media, picked: &[Id], mut body: Div, cx: &mut Context<Self>) -> Div {
        let facts = self.comp.facts.get(&m.id);
        let index = index_of(m);
        // 1. problems: errors first, at most eight then "N more"
        let problems: Vec<comp::Problem> = facts.map(|f| f.problems.clone()).unwrap_or_default();
        let shown = !problems.is_empty();
        let problems_block = {
            let n = problems.len();
            let mut list = div().flex().flex_col().gap_0p5();
            let limit = if self.comp.problems_all { n } else { 8.min(n) };
            for (i, p) in problems.iter().take(limit).enumerate() {
                list = list.child(self.problem_row(i, p, &m.path, &index, cx));
            }
            if n > limit {
                list = list.child(
                    div()
                        .id("comp-problems-more")
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .hover(|d| d.bg(tok::bg_raised()).text_color(tok::text()))
                        .child(format!("{} more", n - limit))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.comp.problems_all = true;
                            cx.notify();
                        })),
                );
            }
            div().flex().flex_col().gap_2().child(section_title("Problems", Some(n))).child(list)
        };
        body = body.child(ui::motion::reveal("comp-problems", 8.0, shown, move || problems_block));

        // 2. the variables, in the composition's order
        let vars: Vec<Variable> = m.composition.as_ref().map(|i| i.variables.clone()).unwrap_or_default();
        if !vars.is_empty() {
            body = body.child(section_title("Variables", None));
            let values = self.comp_values(c, m);
            // several picked: only the variables all of them have; a value they disagree on is "Mixed"
            let others: Vec<(Clip, Media)> = picked
                .iter()
                .filter(|id| **id != c.id)
                .filter_map(|id| {
                    let oc = self.seq()?.clip(*id)?.clone();
                    let om = self.medium(oc.media)?.clone();
                    Some((oc, om))
                })
                .collect();
            for v in vars.iter().filter(|v| {
                others.iter().all(|(_, om)| {
                    om.composition.as_ref().is_some_and(|i| i.variables.iter().any(|x| x.name == v.name))
                })
            }) {
                let mixed = others.iter().any(|(oc, om)| self.comp_values(oc, om).get(&v.name) != values.get(&v.name));
                body = body.child(self.comp_var_row(c, v, values.get(&v.name), mixed, picked, cx));
                let key = format!("cv-{}-{}", c.id, v.name);
                if let Some(sw) = self.colour_swatches(&key, 104.0, clip_setter(c.id, v.name.clone()), cx) {
                    body = body.child(sw);
                }
            }
        }

        // 3. the folder, 4. the bake (a hairline above, no title)
        let folder_name = m.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let full = m.path.display().to_string();
        let (open_index, reveal_path, mid) = (index.clone(), m.path.clone(), m.id);
        let open_index2 = index.clone();
        let folder_row = row(
            "Folder",
            div()
                .flex()
                .items_center()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .id("comp-folder")
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.5))
                        .font_family(ui::MONO)
                        .text_color(tok::text())
                        .underline()
                        .text_decoration_color(tok::border_strong())
                        .cursor_pointer()
                        .tooltip(ui::tip(full))
                        .child(folder_name)
                        .on_click(move |_, _, _| open_at_line(&open_index, 1)),
                )
                .child(div().flex_1())
                .child(
                    ui::icon_button("comp-open", "external-link", tok::text_secondary())
                        .tooltip(ui::tip("Open in editor"))
                        .on_click(move |_, _, _| open_at_line(&open_index2, 1)),
                )
                .child(
                    ui::icon_button("comp-reveal", "folder", tok::text_secondary())
                        .tooltip(ui::tip(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }))
                        .on_click(move |_, _, _| {
                            let _ = lightair_platform::files::reveal(&reveal_path);
                        }),
                )
                .child(
                    ui::icon_button("comp-reload", "rotate-cw", tok::text_secondary())
                        .tooltip(ui::tip("Reload"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(e) = this.reload_composition(mid, cx) {
                                this.note = Some(format!("The composition couldn’t be read: {e}").into());
                            }
                            this.comp.facts.remove(&mid);
                            this.want_comp_facts();
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );
        body.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .mt_2()
                .pt_2()
                .border_t_1()
                .border_color(tok::border())
                .child(folder_row)
                .child(self.bake_row(c, m, cx)),
        )
    }

    /// One problem: what's wrong, where (`index.html:42`); a click opens the file at that line.
    fn problem_row(
        &self,
        i: usize,
        p: &comp::Problem,
        folder: &std::path::Path,
        index: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let error = p.severity == comp::Severity::Error;
        let file = p.file.as_ref().map_or_else(|| index.to_path_buf(), |f| folder.join(f));
        let shown =
            format!("{}:{}", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), p.line);
        let line = p.line;
        let now = std::time::Instant::now();
        let id = ElementId::Name(SharedString::from(format!("comp-problem-{i}")));
        let lit = ui::motion::remembered(&id, 0.0, now);
        let _ = cx;
        div()
            .id(id)
            .flex()
            .items_start()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(px(6.))
            .cursor_pointer()
            .bg(tok::bg_raised().opacity(lit.value(now)))
            .hover(|d| d.bg(tok::bg_raised()))
            .child(ui::icon("triangle-alert").flex_none().mt(px(1.)).size(px(14.)).text_color(if error {
                tok::error()
            } else {
                tok::warn()
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div().text_size(px(12.)).line_height(px(16.)).text_color(tok::text()).child(p.message.clone()),
                    )
                    .child(
                        div().text_size(px(11.)).font_family(ui::MONO).text_color(tok::text_tertiary()).child(shown),
                    ),
            )
            .child(ui::icon("external-link").flex_none().mt(px(2.)).size(px(12.)).text_color(tok::text_tertiary()))
            .on_click(move |_, _, _| open_at_line(&file, line))
            .into_any_element()
    }

    /// One variable's row: its label, then its control, or the variable it's linked to.
    fn comp_var_row(
        &self,
        c: &Clip,
        v: &Variable,
        value: Option<&Value>,
        mixed: bool,
        picked: &[Id],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = format!("values.{}", v.name);
        let linked = c.bind.get(&path).cloned();
        let key = format!("cv-{}-{}", c.id, v.name);
        let group = SharedString::from(format!("cvrow-{}", v.name));
        // a change goes to every composition clip picked that has the variable
        let clips: Vec<Id> = if picked.len() > 1 { picked.to_vec() } else { vec![c.id] };
        let set = multi_clip_setter(clips.clone(), v.name.clone());
        let control = match &linked {
            Some(var) => self.linked_field(&key, c.id, &path, var, v.kind, cx),
            None if mixed => {
                div().flex_1().text_size(px(12.)).text_color(tok::text_tertiary()).child("Mixed").into_any_element()
            }
            None => self.value_control(&key, v, value, None, set, cx),
        };
        let link_button = linked.is_none().then(|| {
            div().flex_none().invisible().group_hover(group.clone(), |s| s.visible()).child(self.link_menu_button(
                &format!("{key}-link"),
                c.id,
                &path,
                v,
                None,
                cx,
            ))
        });
        let tip = description_tip(v);
        div()
            .group(group)
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(30.))
            .child(
                div()
                    .flex_none()
                    .w(px(92.))
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .id(SharedString::from(format!("{key}-label")))
                    .tooltip(ui::tip(tip))
                    .child(label_of(v)),
            )
            .child(div().flex().items_center().gap_1().flex_1().min_w_0().child(control).children(link_button))
            .into_any_element()
    }

    /// A field linked to a project variable: the link, its name and the value it holds now; a
    /// click offers Unlink (the clip keeps the value) or another variable.
    pub(super) fn linked_field(
        &self,
        key: &str,
        clip: Id,
        path: &str,
        var: &str,
        kind: VariableKind,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (media, now) = self.project.as_ref().map_or((Vec::new(), Value::Null), |p| {
            let values = lightair_render::variables::values_of(&p.variables, &p.values);
            (p.media.clone(), values.get(var).cloned().unwrap_or(Value::Null))
        });
        let shown = value_line(&now, kind, &media);
        let others: Vec<String> = self
            .project
            .as_ref()
            .map(|p| p.variables.iter().filter(|x| x.kind == kind && x.name != var).map(|x| x.name.clone()).collect())
            .unwrap_or_default();
        let me = cx.entity().downgrade();
        let (path, var_owned) = (path.to_string(), var.to_string());
        Button::new(SharedString::from(format!("{key}-linked")))
            .small()
            .ghost()
            .flex_1()
            .min_w_0()
            .h(px(24.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .w_full()
                    .min_w_0()
                    .h(px(24.))
                    .px_2()
                    .rounded(px(4.))
                    .bg(tok::info().opacity(0.10))
                    .border_1()
                    .border_color(tok::info().opacity(0.35))
                    .child(ui::icon("link").flex_none().size(px(12.)).text_color(tok::info()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .font_family(ui::MONO)
                            .text_color(tok::info())
                            .child(var.to_string()),
                    )
                    .child(
                        div().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_secondary()).child(shown),
                    ),
            )
            .dropdown_menu(move |menu, window, cx| {
                let (me1, p1, v1) = (me.clone(), path.clone(), var_owned.clone());
                let menu =
                    menu.item(PopupMenuItem::new("Unlink").icon(ui::icon("unlink")).on_click(move |_, _, cx| {
                        let (p1, v1) = (p1.clone(), v1.clone());
                        let _ = me1.update(cx, |this, cx| this.unlink(clip, &p1, &v1, cx));
                    }));
                let (others, me2, p2) = (others.clone(), me.clone(), path.clone());
                menu.submenu("Link to another variable", window, cx, move |mut sub, _, _| {
                    if others.is_empty() {
                        return sub.item(PopupMenuItem::new("No other of this kind").disabled(true));
                    }
                    for o in &others {
                        let (me, p, o) = (me2.clone(), p2.clone(), o.clone());
                        sub = sub.item(PopupMenuItem::new(o.clone()).on_click(move |_, _, cx| {
                            let (p, o) = (p.clone(), o.clone());
                            let _ = me.update(cx, |this, cx| this.bind(clip, &p, Some(o), cx));
                        }));
                    }
                    sub
                })
            })
            .into_any_element()
    }

    /// The link button: the project's variables of the field's kind, then New project variable….
    /// `current`: the value the field holds now (a new variable starts with it).
    pub(super) fn link_menu_button(
        &self,
        id: &str,
        clip: Id,
        path: &str,
        v: &Variable,
        current: Option<Value>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = v.kind;
        let vars: Vec<String> = self
            .project
            .as_ref()
            .map(|p| p.variables.iter().filter(|x| x.kind == kind).map(|x| x.name.clone()).collect())
            .unwrap_or_default();
        let me = cx.entity().downgrade();
        let (path, template) = (path.to_string(), v.clone());
        Button::new(SharedString::from(id.to_string()))
            .icon(ui::icon("link"))
            .xsmall()
            .ghost()
            .tooltip("Link to a project variable")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::label("Link to"));
                for name in &vars {
                    let (me, p, name) = (me.clone(), path.clone(), name.clone());
                    menu = menu.item(PopupMenuItem::new(name.clone()).icon(ui::icon(kind_icon(kind))).on_click(
                        move |_, _, cx| {
                            let (p, n) = (p.clone(), name.clone());
                            let _ = me.update(cx, |this, cx| this.bind(clip, &p, Some(n), cx));
                        },
                    ));
                }
                let (me, p, t, cur) = (me.clone(), path.clone(), template.clone(), current.clone());
                menu.separator().item(PopupMenuItem::new("New project variable…").icon(ui::icon("plus")).on_click(
                    move |_, _, cx| {
                        let (p, t, cur) = (p.clone(), t.clone(), cur.clone());
                        let _ = me.update(cx, |this, cx| this.link_to_new(clip, &p, &t, cur, cx));
                    },
                ))
            })
            .into_any_element()
    }

    /// `clip`'s property `path` bound to project variable `var` (or unbound), one undo step.
    pub(super) fn bind(&mut self, clip: Id, path: &str, var: Option<String>, cx: &mut Context<Self>) {
        let path = path.to_string();
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    match var {
                        Some(v) => {
                            c.bind.insert(path, v);
                        }
                        None => {
                            c.bind.remove(&path);
                        }
                    }
                }
            },
            cx,
        );
        self.comp.vars.uses_for = None;
    }

    /// Unlinked: the clip keeps the value the variable gave it.
    fn unlink(&mut self, clip: Id, path: &str, var: &str, cx: &mut Context<Self>) {
        let now = self
            .project
            .as_ref()
            .and_then(|p| lightair_render::variables::values_of(&p.variables, &p.values).get(var).cloned());
        let (path, name) = (path.to_string(), path.strip_prefix("values.").map(str::to_string));
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    c.bind.remove(&path);
                    if let (Some(n), Some(v)) = (name, now) {
                        c.values.insert(n, v);
                    }
                }
            },
            cx,
        );
        self.comp.vars.uses_for = None;
    }

    /// A new project variable like `template` (its name made free), holding `current`, and the
    /// field linked to it: one undo step.
    fn link_to_new(
        &mut self,
        clip: Id,
        path: &str,
        template: &Variable,
        current: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.project.as_ref() else { return };
        let taken: HashSet<String> = p.variables.iter().map(|v| v.name.clone()).collect();
        let name = (1..)
            .map(|n| if n == 1 { template.name.clone() } else { format!("{}_{n}", template.name) })
            .find(|n| !taken.contains(n))
            .unwrap_or_default();
        let value = current.or_else(|| {
            let c = self.seq()?.clip(clip)?.clone();
            let m = self.medium(c.media)?.clone();
            self.comp_values(&c, &m).get(&template.name).cloned()
        });
        let var = Variable {
            name: name.clone(),
            label: template.label.clone(),
            kind: template.kind,
            default: template.default.clone(),
            choices: template.choices.clone(),
        };
        let path = path.to_string();
        let canvas = self.canvas;
        self.change_project(
            |p| {
                p.variables.push(var);
                if let Some(v) = value {
                    p.values.insert(name.clone(), v);
                }
                if let Some(mut s) = p.seq_mut(canvas)
                    && let Some(c) = s.clip_mut(clip)
                {
                    c.bind.insert(path, name);
                }
            },
            cx,
        );
        self.comp.vars.uses_for = None;
    }

    /// The bake: its state, and the one button that does something about it.
    fn bake_row(&self, c: &Clip, m: &Media, cx: &mut Context<Self>) -> AnyElement {
        let values = self.comp_values(c, m);
        let info = m.composition.clone().unwrap_or_default();
        let current = info.bake_for(&m.path, &values).is_some();
        let baking = self.comp.baking.contains(&m.id) && !current;
        let failed = !current && !baking && self.comp.bake_failed.contains_key(&m.id);
        let (icon, colour, text, button): (&str, Hsla, &str, Option<&str>) = if current {
            ("circle-check", tok::ok(), "Baked", None)
        } else if failed {
            ("circle-alert", tok::error(), "Bake failed", Some("Try again"))
        } else if baking {
            ("clock", tok::text_secondary(), "Baking", Some("Stop"))
        } else if !info.bakes.is_empty() {
            ("clock", tok::warn(), "Bake pending", Some("Bake now"))
        } else {
            ("ban", tok::text_tertiary(), "Not baked", Some("Bake now"))
        };
        let now = std::time::Instant::now();
        let shade = ui::motion::remembered(
            &ElementId::Name(SharedString::from(format!("comp-bake-{}", m.id))),
            if current { 1.0 } else { 0.0 },
            now,
        );
        let colour = if current { ui::motion::mix_color(tok::warn(), tok::ok(), shade.value(now)) } else { colour };
        let mid = m.id;
        let state = div()
            .flex()
            .items_center()
            .gap_1p5()
            .flex_1()
            .min_w_0()
            .child(ui::icon(icon).flex_none().size(px(14.)).text_color(colour))
            .child(div().min_w_0().truncate().text_size(px(12.)).text_color(tok::text()).child(text))
            .child(div().flex_1())
            .child(ui::motion::ticking(shade.moving(now)))
            .children(button.map(|b| {
                Button::new("comp-bake").label(b).small().ghost().flex_none().on_click(cx.listener(
                    move |this, _, _, cx| {
                        if this.comp.baking.contains(&mid) {
                            // (the bake runs to its end; it's no longer waited for here)
                            this.comp.baking.remove(&mid);
                        } else {
                            this.comp.bake_failed.remove(&mid);
                            this.comp.baking.insert(mid);
                            this.bake_composition(mid, cx);
                        }
                        cx.notify();
                    },
                ))
            }));
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(30.))
            .child(
                div()
                    .flex_none()
                    .w(px(92.))
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child("Bake")
                    .child(ui::info("comp-bake-tip", "A video copy of this clip, for the phone and for exports without a browser. Made after it stops changing.")),
            )
            .child(state)
            .into_any_element()
    }

    // ------------------------------------------------------------ screen 7: on the timeline

    /// Whether `m` is a composition (its clips are olive and carry its marks).
    pub(super) fn is_comp(m: Option<&Media>) -> bool {
        m.is_some_and(|m| m.kind == MediaKind::Composition)
    }

    /// What starts a composition clip's name strip: the lint pill (when it has problems), the
    /// chevron that shows its inner lanes, and the `code` icon.
    pub(super) fn comp_strip_start(&self, c: &Clip, m: &Media, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let facts = self.comp.facts.get(&m.id);
        let errors = facts.map_or(0, |f| f.problems.iter().filter(|p| p.severity == comp::Severity::Error).count());
        let warnings = facts.map_or(0, |f| f.problems.len()) - errors;
        if errors + warnings > 0 {
            let first = facts.and_then(|f| f.problems.first()).map(|p| p.message.clone()).unwrap_or_default();
            let cid = c.id;
            out.push(
                div()
                    .id(SharedString::from(format!("comp-lint-{cid}")))
                    .flex_none()
                    .h(px(15.))
                    .px(px(3.))
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .rounded(px(4.))
                    .bg(rgba(0x0000008C))
                    .cursor_pointer()
                    .child(ui::icon("triangle-alert").size(px(11.)).text_color(if errors > 0 {
                        tok::error()
                    } else {
                        tok::warn()
                    }))
                    .when(errors > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::error())
                                .child(errors.to_string()),
                        )
                    })
                    .tooltip(ui::tip(first))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pick_only(Some(cid));
                            this.tab = InspectorTab::Composition;
                            this.inspector_scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
        let cid = c.id;
        let open = self.comp.expanded.contains(&cid);
        let now = std::time::Instant::now();
        let turn = ui::motion::remembered(
            &ElementId::Name(SharedString::from(format!("comp-chev-{cid}"))),
            if open { 1.0 } else { 0.0 },
            now,
        );
        out.push(
            div()
                .id(SharedString::from(format!("comp-chev-{cid}")))
                .flex_none()
                .size(px(15.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(ui::disclosure(turn.value(now)).size(px(11.)).text_color(rgb(0xFFFFFF)))
                .child(ui::motion::ticking(turn.moving(now)))
                .tooltip(ui::tip(if open { "Hide inner clips" } else { "Show inner clips" }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_inner(cid, cx);
                    }),
                )
                .into_any_element(),
        );
        out.push(ui::icon("code").flex_none().size(px(11.)).text_color(rgba(0xFFFFFFD0)).into_any_element());
        out
    }

    /// The bake-pending pill at the right of a composition clip's strip (only when the project
    /// has a bake to keep up: one exists).
    pub(super) fn comp_strip_end(&self, c: &Clip, m: &Media) -> Option<AnyElement> {
        let info = m.composition.as_ref()?;
        if info.bakes.is_empty() {
            return None;
        }
        let values = self.comp_values(c, m);
        if info.bake_for(&m.path, &values).is_some() {
            return None;
        }
        Some(
            div()
                .id(SharedString::from(format!("comp-pending-{}", c.id)))
                .flex_none()
                .ml_auto()
                .mr(px(10.))
                .size(px(15.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(rgba(0x0000008C))
                .child(ui::icon("clock").size(px(11.)).text_color(tok::warn()))
                .tooltip(ui::tip("Changed on the desktop: bake pending"))
                .into_any_element(),
        )
    }

    /// Shows or hides a composition clip's inner lanes.
    pub(super) fn toggle_inner(&mut self, clip: Id, cx: &mut Context<Self>) {
        if !self.comp.expanded.remove(&clip) {
            self.comp.expanded.insert(clip);
            self.want_comp_facts();
        }
        cx.notify();
    }

    /// Timeline › Show inner clips: the picked composition clips' lanes shown (or hidden, when
    /// they all show).
    pub(super) fn toggle_inner_picked(&mut self, cx: &mut Context<Self>) {
        let comps: Vec<Id> = self
            .picked
            .iter()
            .copied()
            .filter(|id| {
                self.seq()
                    .and_then(|s| s.clip(*id))
                    .and_then(|c| self.medium(c.media))
                    .is_some_and(|m| m.kind == MediaKind::Composition)
            })
            .collect();
        if comps.is_empty() {
            self.note = Some("Pick a composition clip first.".into());
            cx.notify();
            return;
        }
        let all_open = comps.iter().all(|c| self.comp.expanded.contains(c));
        for c in comps {
            if all_open {
                self.comp.expanded.remove(&c);
            } else {
                self.comp.expanded.insert(c);
            }
        }
        self.want_comp_facts();
        cx.notify();
    }

    // ------------------------------------------------------------ adding compositions

    /// Add Composition…: a folder (or an HTML file) picked, added at the playhead.
    pub(super) fn add_composition(&mut self, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Add".into()),
        });
        let (tx, at) = (self.tx.clone(), self.playhead);
        cx.spawn(async move |_, _| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            std::thread::spawn(move || Self::read_files(paths, Put::At(at), tx));
        })
        .detach();
    }

    /// The block `key` copied into the project and added at `at` (the playhead when `None`), on
    /// `track` if given: the clip picked, the inspector on Composition.
    pub(super) fn add_block(&mut self, key: &str, at: Option<u64>, track: Option<usize>, cx: &mut Context<Self>) {
        if self.read_only() {
            self.refuse_read_only(cx);
            return;
        }
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        let Some(ws) = self.workspace.clone() else { return };
        let Some(b) = compositions::block(key) else { return };
        let made = compositions::copy_into_workspace(&b.folder, &ws, &b.name)
            .and_then(|folder| compositions::media_of(&folder));
        let m = match made {
            Ok(m) => m,
            Err(e) => {
                self.note = Some(format!("“{}” couldn’t be added: {e}", b.name).into());
                cx.notify();
                return;
            }
        };
        let (id, folder) = (m.id, m.path.clone());
        self.take_media(vec![Part::of(m)], Put::At(at.unwrap_or(self.playhead)), track, cx);
        compositions::watch(&folder);
        let clip = self.seq().and_then(|s| {
            s.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.media == id && c.content.is_none()).map(|c| c.id)
        });
        if clip.is_some() {
            self.pick_only(clip);
            self.tab = InspectorTab::Composition;
            self.want_comp_facts();
        }
        cx.notify();
    }

    /// Bake Compositions: every composition in the project baked (those that need it).
    pub(super) fn bake_compositions(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<Id> = self
            .project
            .as_ref()
            .map(|p| p.media.iter().filter(|m| m.kind == MediaKind::Composition).map(|m| m.id).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            self.note = Some("This project has no compositions to bake.".into());
            cx.notify();
            return;
        }
        for id in ids {
            self.comp.baking.insert(id);
            self.bake_composition(id, cx);
        }
        cx.notify();
    }

    /// A panel of the Editor brought forward (by its saved name).
    pub(super) fn show_pane(&self, name: &'static str, cx: &mut Context<Self>) {
        if let Some(show) = self.comp.show_pane.clone() {
            cx.defer(move |cx| show(name, cx));
        }
    }

    /// For the shell: how it brings an Editor panel forward.
    pub fn set_show_pane(&mut self, show: ShowPane) {
        self.comp.show_pane = Some(show);
    }
}

/// A section's title with its count beside it ("Problems  2").
pub(super) fn section_title(name: &'static str, count: Option<usize>) -> Div {
    looks::label(name).flex().items_center().gap_1p5().children(count.map(|n| {
        div().text_size(px(11.)).font_weight(FontWeight::NORMAL).text_color(tok::text_tertiary()).child(n.to_string())
    }))
}

/// An inspector row: its label (92 px), then its control.
pub(super) fn row(name: &'static str, control: AnyElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(30.))
        .child(div().flex_none().w(px(92.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
        .child(div().flex().flex_1().min_w_0().child(control))
}

/// A variable's tooltip: its name, and what it's for when the composition says.
fn description_tip(v: &Variable) -> String {
    format!("{} · {}", v.name, kind_name(v.kind))
}

/// A setter for one clip's value.
pub(super) fn clip_setter(clip: Id, name: String) -> SetValue {
    multi_clip_setter(vec![clip], name)
}

/// A setter for several clips' value (those that have the variable).
fn multi_clip_setter(clips: Vec<Id>, name: String) -> SetValue {
    Rc::new(move |this: &mut EditSession, v: Value, cx: &mut Context<EditSession>| {
        let (clips, name) = (clips.clone(), name.clone());
        this.change(
            |s| {
                for id in clips {
                    if let Some(c) = s.clip_mut(id) {
                        c.values.insert(name.clone(), v.clone());
                    }
                }
            },
            cx,
        );
    })
}

/// A setter that takes typed hex ("#F5B841", "F5B841", "#FFF") and passes on a colour.
pub(super) fn hex_setter(set: SetValue) -> SetValue {
    Rc::new(move |this: &mut EditSession, v: Value, cx: &mut Context<EditSession>| {
        if lightair_render::variables::colour_of(&v).is_some() {
            let hex = hex_of(&v);
            set(this, Value::String(hex), cx);
        }
    })
}

impl EditSession {
    /// For the check driver: the compositions' screens put in a state to look at. `block <id>`
    /// (added at the playhead), `pick` (the first composition clip, its Composition tab),
    /// `expand` (its inner lanes), `batch <file>` (Export on its Batch tab with that file),
    /// `batch-done` (the last batch's result shown), `preview <file>` (the Variables panel
    /// previewing its first row), `new-sheet`, `sheet-pick <n>` (a template picked), `rendering`
    /// (the canvas's line as while the player waits for the first composition clip's frame;
    /// `rendering-off`), `naming-choice` (the Variables panel's card for a new choice),
    /// `edit-choices <name>`, `inner-move <element id> <start s>` (an inner clip moved, as a drag
    /// on its lane does), `undo` / `redo`, `installed` (the Blocks panel at its Installed).
    pub fn check_comp(&mut self, line: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let first_comp = || {
            self.seq().and_then(|s| {
                s.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| self.medium(c.media).is_some_and(|m| m.kind == MediaKind::Composition))
                    .map(|c| c.id)
            })
        };
        match cmd {
            "block" => self.add_block(rest.trim(), None, None, cx),
            "pick" => {
                let c = first_comp();
                self.pick_only(c);
                self.tab = InspectorTab::Composition;
                self.want_comp_facts();
            }
            "expand" => {
                if let Some(c) = first_comp() {
                    self.comp.expanded.insert(c);
                    self.want_comp_facts();
                }
            }
            "batch" => {
                self.open_export(cx);
                let file = PathBuf::from(rest.trim());
                match super::batch::read_rows(&file) {
                    Ok((columns, rows)) => {
                        let b = &mut self.comp.batch;
                        b.tab = true;
                        b.file = Some(file);
                        b.columns = columns;
                        b.rows = rows;
                        b.at = 0;
                        b.error = None;
                        b.finished = false;
                    }
                    Err(e) => tracing::warn!(error = %e, "check driver: the batch file"),
                }
            }
            "batch-done" => {
                self.comp.batch.finished = true;
            }
            "preview" => {
                if let Ok((columns, rows)) = super::batch::read_rows(std::path::Path::new(rest.trim())) {
                    self.comp.vars.preview = Some(super::variables_panel::Preview {
                        file: PathBuf::from(rest.trim()),
                        columns,
                        rows,
                        at: 0,
                        dropped: Default::default(),
                    });
                    self.preview_row(0, cx);
                }
            }
            "new-sheet" => {
                self.export_panel = None;
                self.open_new_sheet(cx);
            }
            "close" => {
                if self.comp.batch.running.is_none() {
                    self.export_panel = None;
                }
                self.comp.sheet = None;
                self.comp.vars.naming = None;
            }
            "batch-run" => self.start_batch(false, cx),
            "show" => {
                let name: &'static str = match rest.trim() {
                    "blocks" => "editor-blocks",
                    "variables" => "editor-variables",
                    _ => "editor-inspector",
                };
                self.show_pane(name, cx);
            }
            "naming" => self.start_naming_var(VariableKind::Text, None, cx),
            "naming-choice" => self.start_naming_var(VariableKind::Choice, None, cx),
            "edit-choices" => self.check_edit_choices(rest.trim(), cx),
            "rendering" => {
                let media = first_comp().and_then(|c| self.seq()?.clip(c)).map(|c| c.media);
                self.comp.rendering = media;
                self.comp.rendering_ended = None;
            }
            "rendering-off" => self.comp.rendering = None,
            "inner-move" => {
                let mut words = rest.split_whitespace();
                let (Some(elem), Some(start)) = (words.next(), words.next().and_then(|s| s.parse::<f64>().ok())) else {
                    tracing::warn!("check driver: inner-move <element id> <start s>");
                    return;
                };
                let Some(m) = first_comp().and_then(|c| self.seq()?.clip(c)).map(|c| c.media) else { return };
                let Some(medium) = self.medium(m).cloned() else { return };
                let index = index_of(&medium);
                let written = std::fs::read_to_string(&index).map_err(|e| e.to_string()).and_then(|before| {
                    let after = comp::move_element(&before, elem, Some(start), None).map_err(|e| e.to_string())?;
                    std::fs::write(&index, &after).map_err(|e| e.to_string())?;
                    Ok((before, after))
                });
                match written {
                    Ok((before, after)) => {
                        let edit = super::FileEdit { path: index, before, after, name: format!("Moved #{elem}") };
                        if let Err(e) = self.file_edited(m, edit, cx) {
                            tracing::warn!(error = %e, "check driver: inner-move");
                        }
                        self.want_comp_facts();
                    }
                    Err(e) => tracing::warn!(error = %e, "check driver: inner-move"),
                }
            }
            "undo" => self.undo(true, cx),
            "redo" => self.undo(false, cx),
            "installed" => {
                let n = super::compositions::blocks()
                    .iter()
                    .map(|b| b.kind.clone())
                    .collect::<std::collections::BTreeSet<_>>()
                    .len();
                self.comp.blocks.scroll.scroll_to_item(n);
            }
            "uses" => self.comp.vars.open_uses = Some(rest.trim().to_string()),
            "colour" => self.comp.colour_open = Some(rest.trim().to_string()),
            "sheet-pick" => {
                if let (Some(s), Ok(n)) = (&mut self.comp.sheet, rest.trim().parse::<usize>()) {
                    s.picked = (n < s.templates.len()).then_some(n);
                }
            }
            _ => tracing::warn!(cmd, "check driver: no such editor-comp command"),
        }
        cx.notify();
    }
}

/// What keeps a raw take's widget from being drawn as it was on air: why it can't be drawn at all,
/// or the pictures that weren't saved with it.
fn recorded_widget_trouble(folder: &Path) -> (Option<String>, Vec<comp::Problem>) {
    let problem = |severity, rule, message: String| comp::Problem { severity, rule, message, line: 0, element: None, file: None };
    match lightair_widgets::take::Replay::open(folder, &Default::default()) {
        Err(e) => {
            let e = format!("This widget can't be drawn again: {e}.");
            (Some(e.clone()), vec![problem(comp::Severity::Error, "recorded-widget", e)])
        }
        Ok(r) => {
            let missing = match r.doc.missing.len() {
                0 => Vec::new(),
                1 => vec!["A picture couldn't be saved with the recording, so it's left out.".to_string()],
                n => vec![format!("{n} pictures couldn't be saved with the recording, so they're left out.")],
            };
            (None, missing.into_iter().map(|m| problem(comp::Severity::Warning, "recorded-widget", m)).collect())
        }
    }
}
