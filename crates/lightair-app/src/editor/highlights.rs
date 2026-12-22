//! The Highlights panel (docs/plans/highlights.md): the moments worth keeping in a long stream
//! recording, found from its moments log (the chat and the program's level each second, and the
//! markers set while live: `crate::moments_log`), its sound and its transcript
//! (`lightair_render::moments`), listed strongest first, each trimmed and checked; the checked
//! ones become clips, each on a canvas of its own, or vertical shorts.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use gpui_kit::component::Disableable;
use lightair_render::moments::{self, Kind as Found, Log, Mark, Moment, Options, Peak, Sources};
use lightair_render::speech::Word;

use super::*;

/// The keywords listened for until others are set.
const KEYWORDS: [&str; 3] = ["clip it", "let's go", "no way"];
/// How many of the strongest start checked.
const CHECKED_FIRST: usize = 5;
/// Moments given a still at once.
const STILLS: usize = 40;
/// A still's size (twice the row's 72×40, for sharp screens).
const STILL: (u32, u32) = (144, 80);
/// Bars in the activity strip.
const BARS: usize = 72;

/// A recording the panel can look at.
#[derive(Clone, PartialEq)]
pub(super) struct Recording {
    path: PathBuf,
    name: String,
    duration_ms: u64,
    /// Its Library item, and the markers the Library keeps for it.
    item: Option<Id>,
    markers: Vec<Mark>,
}

/// What was read of a recording; the finder works on it again whenever a setting changes.
struct Read {
    path: PathBuf,
    duration_ms: u64,
    log: Option<Log>,
    /// The level per second, read from the file when the log has none.
    level: Vec<f32>,
    words: Vec<Word>,
    markers: Vec<Mark>,
}

/// A recording being read (on a thread).
struct Reading {
    /// How far, in thousandths.
    progress: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

/// A trim handle being dragged: which moment, which end, and the bar's span (ms) when it began.
#[derive(Clone, Copy)]
struct TrimDrag {
    moment: u64,
    out: bool,
    span: (u64, u64),
}

pub(super) struct Highlights {
    recordings: Option<Vec<Recording>>,
    source: Option<Recording>,
    opts: Options,
    keywords: Vec<String>,
    keyword_input: Option<Entity<InputState>>,
    tune: bool,
    by_time: bool,
    shorts: bool,
    reading: Option<Reading>,
    read: Option<Read>,
    peaks: Vec<Peak>,
    counts: [usize; 4],
    moments: Vec<Moment>,
    /// Checked, picked, and trimmed moments, by their peak (ms).
    checked: HashSet<u64>,
    picked: Option<u64>,
    trims: HashMap<u64, (u64, u64)>,
    stills: HashMap<u64, Arc<RenderImage>>,
    stills_asked: HashSet<u64>,
    drag: Option<TrimDrag>,
    /// The trim bar's left edge and width, as last laid out (window px).
    bar: Rc<Cell<(f32, f32)>>,
    problem: Option<String>,
    /// The last "Make" (for the Remote API): the canvases made.
    made: Vec<Id>,
}

impl Default for Highlights {
    fn default() -> Highlights {
        Highlights {
            recordings: None,
            source: None,
            opts: Options::default(),
            keywords: KEYWORDS.iter().map(|k| k.to_string()).collect(),
            keyword_input: None,
            tune: false,
            by_time: false,
            shorts: false,
            reading: None,
            read: None,
            peaks: Vec::new(),
            counts: [0; 4],
            moments: Vec::new(),
            checked: HashSet::new(),
            picked: None,
            trims: HashMap::new(),
            stills: HashMap::new(),
            stills_asked: HashSet::new(),
            drag: None,
            bar: Rc::new(Cell::new((0.0, 0.0))),
            problem: None,
            made: Vec::new(),
        }
    }
}

fn kind_colour(k: Found) -> Hsla {
    match k {
        Found::Chat => tok::info(),
        Found::Loud => tok::warn(),
        Found::Keyword => tok::ok(),
        Found::Marker => tok::live(),
    }
}

fn kind_icon(k: Found) -> &'static str {
    match k {
        Found::Chat => "message-circle",
        Found::Loud => "volume-2",
        Found::Keyword => "search",
        Found::Marker => "flag",
    }
}

/// "1:42:10", "0:36".
fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn mono(t: impl Into<SharedString>, size: f32, colour: Hsla) -> Div {
    div().flex_none().font_family(crate::ui::MONO).text_size(px(size)).text_color(colour).child(t.into())
}

impl EditSession {
    /// The workspace's stream recordings (newest first), then the project's other videos.
    fn hl_list(&self) -> Vec<Recording> {
        let mut out: Vec<Recording> = Vec::new();
        if let Some(ws) = &self.workspace {
            for item in Index::load(ws).newest_first() {
                if item.kind != Kind::Recording {
                    continue;
                }
                let Some(f) = item.files.iter().find(|f| crate::moments_log::is_video(&f.path) && f.path.exists())
                else {
                    continue;
                };
                let duration_ms = item.duration_ms.or_else(|| lightair_store::recordings::mp4_duration_ms(&f.path));
                out.push(Recording {
                    path: f.path.clone(),
                    name: item.title.clone(),
                    duration_ms: duration_ms.unwrap_or(0),
                    item: Some(item.id),
                    markers: item.markers.iter().map(|m| Mark { at_ms: m.at_ms, label: m.label.clone() }).collect(),
                });
            }
        }
        if let Some(p) = &self.project {
            for m in &p.media {
                if m.kind == MediaKind::Video && m.studio_take.is_none() && !out.iter().any(|r| r.path == m.path) {
                    out.push(Recording {
                        path: m.path.clone(),
                        name: m.name.clone(),
                        duration_ms: m.duration_ms,
                        item: m.item,
                        markers: Vec::new(),
                    });
                }
            }
        }
        out
    }

    /// Looks at `rec`: what it holds is read again, and its moments found.
    fn hl_choose(&mut self, rec: Recording, cx: &mut Context<Self>) {
        let h = &mut self.highlights;
        if let Some(r) = h.reading.take() {
            r.stop.store(true, Ordering::Relaxed);
        }
        if h.source.as_ref().is_none_or(|s| s.path != rec.path) {
            h.checked.clear();
            h.picked = None;
            h.trims.clear();
            for (_, s) in h.stills.drain() {
                cx.drop_image(s, None);
            }
            h.stills_asked.clear();
        }
        h.source = Some(rec);
        h.read = None;
        h.peaks.clear();
        h.moments.clear();
        h.problem = None;
        self.hl_read(cx);
    }

    /// Reads the recording looked at on a thread: its log, its sound when the log has no
    /// level, its words (when the project's copy of it was transcribed).
    fn hl_read(&mut self, cx: &mut Context<Self>) {
        let Some(rec) = self.highlights.source.clone() else { return };
        let words = self
            .project
            .as_ref()
            .and_then(|p| p.media.iter().find(|m| m.path == rec.path))
            .and_then(|m| m.transcript.as_ref())
            .map(|t| t.words.clone())
            .unwrap_or_default();
        let progress = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        self.highlights.reading = Some(Reading { progress: progress.clone(), stop: stop.clone() });
        let slot: Arc<Mutex<Option<Result<Read, String>>>> = Arc::new(Mutex::new(None));
        let put = slot.clone();
        std::thread::spawn(move || {
            let r = (|| {
                let log = Log::load(&moments::log_path(&rec.path));
                let mut duration_ms = rec.duration_ms;
                if duration_ms == 0 {
                    duration_ms = Media::from_file(&rec.path).map(|m| m.duration_ms).unwrap_or(0);
                }
                let level = match &log {
                    Some(l) if !l.loudness.is_empty() => Vec::new(),
                    _ => moments::loudness_of_file(&rec.path, duration_ms, &|f| {
                        progress.store((f * 1000.0) as u32, Ordering::Relaxed);
                        !stop.load(Ordering::Relaxed)
                    })
                    .map_err(|e| format!("Couldn't read its sound: {e}"))?,
                };
                if duration_ms == 0 {
                    duration_ms = level.len() as u64 * 1000;
                }
                Ok(Read { path: rec.path.clone(), duration_ms, log, level, words, markers: rec.markers.clone() })
            })();
            *put.lock().unwrap() = Some(r);
        });
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let done = slot.lock().unwrap().take();
                let more = this.update(cx, |this, cx| match done {
                    Some(r) => {
                        this.hl_was_read(r, cx);
                        false
                    }
                    None => {
                        // (only the panel shows how far it is)
                        cx.emit(Tick::Highlights);
                        this.highlights.reading.is_some()
                    }
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn hl_was_read(&mut self, r: Result<Read, String>, cx: &mut Context<Self>) {
        let h = &mut self.highlights;
        // (a read the panel moved on from)
        let current = h.source.as_ref().map(|s| &s.path);
        match r {
            Ok(read) if Some(&read.path) == current => {
                h.reading = None;
                // (a file picked with no length known: its length, now that it's read)
                for r in h.source.iter_mut().chain(h.recordings.iter_mut().flatten()) {
                    if r.path == read.path && r.duration_ms == 0 {
                        r.duration_ms = read.duration_ms;
                    }
                }
                h.read = Some(read);
                self.hl_peaks();
                self.hl_stills(cx);
            }
            Err(e) => {
                h.reading = None;
                h.problem = Some(e);
            }
            Ok(_) => {}
        }
        cx.notify();
    }

    /// The peaks found again (the keywords changed, or it was read).
    fn hl_peaks(&mut self) {
        let h = &mut self.highlights;
        let Some(read) = &h.read else { return };
        let level = (!read.level.is_empty()).then_some(read.level.as_slice());
        h.peaks = moments::peaks(&Sources {
            log: read.log.as_ref(),
            loudness: level,
            words: &read.words,
            keywords: &h.keywords,
            markers: &read.markers,
        });
        self.hl_moments();
    }

    /// The moments made again of the peaks (a setting changed).
    fn hl_moments(&mut self) {
        let h = &mut self.highlights;
        let Some(read) = &h.read else { return };
        let fresh = h.moments.is_empty() && h.checked.is_empty();
        h.moments = moments::find(&h.peaks, &h.opts, read.duration_ms);
        h.counts = moments::counts(&h.peaks, &h.opts, read.duration_ms);
        let peaks: HashSet<u64> = h.moments.iter().map(|m| m.peak_ms).collect();
        h.checked.retain(|p| peaks.contains(p));
        if fresh {
            h.checked.extend(h.moments.iter().take(CHECKED_FIRST).map(|m| m.peak_ms));
        }
        if h.picked.is_some_and(|p| !peaks.contains(&p)) {
            h.picked = None;
        }
    }

    /// Stills for the moments listed (on a thread, a few at a time).
    fn hl_stills(&mut self, cx: &mut Context<Self>) {
        let h = &mut self.highlights;
        let Some(src) = h.source.clone() else { return };
        let wanted: Vec<u64> =
            h.moments.iter().take(STILLS).map(|m| m.peak_ms).filter(|p| !h.stills_asked.contains(p)).collect();
        if wanted.is_empty() {
            return;
        }
        h.stills_asked.extend(wanted.iter().copied());
        let path = src.path.clone();
        cx.spawn(async move |this, cx| {
            for at in wanted {
                let file = path.clone();
                let still = cx
                    .background_executor()
                    .spawn(async move {
                        // (nothing a privacy cut hid)
                        let m = Media::from_file(&file).ok()?;
                        if lightair_render::covers::is_covered(&m, at) {
                            return None;
                        }
                        // (nor faces that were blurred live)
                        let blur = lightair_render::face_blur::was_on(&m);
                        let mut px = lightair_render::media::frame_at(&file, at, STILL).ok()?;
                        if let Some(b) = blur {
                            use lightair_render::face_blur;
                            px = face_blur::still(&b, &m, at, 100, &px, STILL).or_else(|| face_blur::covered_still(&px, STILL))?;
                        }
                        for p in px.as_chunks_mut::<4>().0 {
                            p.swap(0, 2);
                        }
                        image_of(px, STILL)
                    })
                    .await;
                let going = this.update(cx, |this, cx| {
                    let same = this.highlights.source.as_ref().is_some_and(|s| s.path == path);
                    if let Some(s) = still.filter(|_| same) {
                        this.highlights.stills.insert(at, s);
                        cx.emit(Tick::Highlights);
                    }
                    same
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// The moment's range, as trimmed.
    fn hl_range(&self, m: &Moment) -> (u64, u64) {
        self.highlights.trims.get(&m.peak_ms).copied().unwrap_or((m.in_ms, m.out_ms))
    }

    /// The moments in the order listed.
    fn hl_listed(&self) -> Vec<Moment> {
        let mut list = self.highlights.moments.clone();
        if self.highlights.by_time {
            list.sort_by_key(|m| m.peak_ms);
        }
        list
    }

    /// The checked moments as clips: each on a canvas of its own (vertical for shorts, with
    /// captions where the recording has words), in one undo step. How many.
    pub(super) fn hl_make(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let src = self.highlights.source.clone().ok_or("no recording chosen")?;
        let picks: Vec<(u64, u64, u64)> = self
            .hl_listed()
            .iter()
            .filter(|m| self.highlights.checked.contains(&m.peak_ms))
            .map(|m| {
                let (a, b) = self.hl_range(m);
                (m.peak_ms, a, b)
            })
            .collect();
        if picks.is_empty() {
            return Err("no moments checked".into());
        }
        // a project made for them: its empty first canvas goes once they're in
        let fresh = self.project.is_none();
        if fresh {
            self.new_project("Highlights", cx);
        }
        let known = self.project.as_ref().and_then(|p| p.media.iter().find(|m| m.path == src.path).cloned());
        let medium = match known {
            Some(m) => m,
            None => {
                let mut m = Media::from_file(&src.path).map_err(|e| e.to_string())?;
                m.name = src.name.clone();
                m.item = src.item;
                m
            }
        };
        let words = self.highlights.read.as_ref().map(|r| r.words.clone()).unwrap_or_default();
        let shorts = self.highlights.shorts;
        let fps = self.seq().map_or(30.0, |s| s.fps);
        let size = if medium.width >= 2 && medium.height >= 2 {
            (medium.width & !1, medium.height & !1)
        } else {
            (1920, 1080)
        };
        let mut made = Vec::new();
        let mut following: Vec<Id> = Vec::new();
        self.change_project(
            |p| {
                let media = p.add_media(medium);
                for (peak, a, b) in &picks {
                    let name = format!("Moment {}", clock(*peak));
                    let mut id = p.add_canvas(Some(&name), size, fps);
                    let lightair_render::sequence::Project { media: all, canvases, .. } = p;
                    if let Some(c) = canvases.iter_mut().find(|c| c.id == id) {
                        let mut s = SeqMut::new(all, &mut c.sequence);
                        if let Some(clip) = s.place(media, 0, None)
                            && let Some(k) = s.clip_mut(clip)
                        {
                            k.in_ms = *a;
                            k.out_ms = *b;
                        }
                    }
                    if shorts {
                        let short = size.0.min(size.1) & !1;
                        let tall = (short, (short * 16 / 9) & !1);
                        // its frame follows the speaker (auto-reframe), not the centre
                        let Some((v, followed)) = p.copy_canvas_following(
                            id,
                            (tall.0.max(2), tall.1.max(2)),
                            Default::default(),
                            Some(&format!("{name} · Short")),
                        ) else {
                            continue;
                        };
                        following.extend(followed);
                        p.delete_canvas(id);
                        id = v;
                        // its words as captions, in the clip's time
                        let said: Vec<Word> = words
                            .iter()
                            .filter(|w| w.start_ms >= *a && w.end_ms <= *b)
                            .map(|w| Word { start_ms: w.start_ms - a, end_ms: w.end_ms - a, text: w.text.clone() })
                            .collect();
                        if !said.is_empty()
                            && let Some(c) = p.canvas_mut(id)
                        {
                            let t = lightair_render::speech::Transcript { language: String::new(), words: said };
                            let lines = lightair_render::speech::caption_lines_timed(&t, 32);
                            let (style, place) = c.sequence.caption_style();
                            c.sequence.set_captions_timed(&lines, &style, place, Default::default());
                        }
                    }
                    made.push(id);
                }
                if fresh {
                    let empty: Vec<Id> = p
                        .canvases
                        .iter()
                        .filter(|c| !made.contains(&c.id) && c.sequence.tracks.iter().all(|t| t.clips.is_empty()))
                        .map(|c| c.id)
                        .collect();
                    for id in empty {
                        p.delete_canvas(id);
                    }
                }
            },
            cx,
        );
        for clip in following {
            self.analyse_reframe(clip, cx);
        }
        let n = made.len();
        if let Some(first) = made.first() {
            self.show_canvas(*first, cx);
        }
        self.highlights.made = made;
        self.note = Some(
            match (n, shorts) {
                (1, false) => "Made 1 clip".to_string(),
                (1, true) => "Made 1 short".to_string(),
                (n, false) => format!("Made {n} clips"),
                (n, true) => format!("Made {n} shorts"),
            }
            .into(),
        );
        cx.notify();
        Ok(n)
    }

    /// The Highlights panel.
    pub(super) fn highlights_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.highlights.recordings.is_none() {
            let list = self.hl_list();
            // the newest stream recording, the first time
            if self.highlights.source.is_none()
                && let Some(first) = list.first().cloned()
            {
                self.hl_choose(first, cx);
            }
            self.highlights.recordings = Some(list);
        }
        if self.highlights.tune && self.highlights.keyword_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a keyword"));
            let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    let typed = input.read(cx).value().trim().to_string();
                    if !typed.is_empty() && !this.highlights.keywords.iter().any(|k| k.eq_ignore_ascii_case(&typed)) {
                        this.highlights.keywords.push(typed);
                        this.hl_peaks();
                        this.hl_stills(cx);
                    }
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                    cx.notify();
                }
            });
            self._subscriptions.push(sub);
            self.highlights.keyword_input = Some(input);
        }
        let Some(src) = self.highlights.source.clone() else { return self.hl_no_recording(cx) };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(tok::bg_panel())
            .child(self.hl_controls(&src, cx))
            .child(self.hl_list_head(cx))
            .child(self.hl_body(cx))
            .child(self.hl_footer(cx))
            .into_any_element()
    }

    fn hl_no_recording(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .p_4()
            .child(ui::icon("film").size(px(20.)).text_color(tok::text_tertiary()))
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Pick a stream recording"))
            .child(
                Button::new("hl-choose")
                    .label("Choose recording")
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.hl_pick_file(cx))),
            )
            .child(ui::info(
                "hl-choose-info",
                "Recordings made while live in Lightair keep a chat log and your markers.",
            ))
            .into_any_element()
    }

    /// A video file picked to look at.
    fn hl_pick_file(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let rec = Recording { path, name, duration_ms: 0, item: None, markers: Vec::new() };
                if let Some(list) = &mut this.highlights.recordings
                    && !list.iter().any(|r| r.path == rec.path)
                {
                    list.insert(0, rec.clone());
                }
                this.hl_choose(rec, cx);
            });
        })
        .detach();
    }

    /// The recording, the kinds looked for, Tune, and the activity strip.
    fn hl_controls(&mut self, src: &Recording, cx: &mut Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let list = self.highlights.recordings.clone().unwrap_or_default();
        let current = src.path.clone();
        let shown =
            if src.duration_ms > 0 { format!("{} · {}", src.name, clock(src.duration_ms)) } else { src.name.clone() };
        let picker = Button::new("hl-recording")
            .label(shown)
            .small()
            .outline()
            .min_w_0()
            .flex_1()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for r in list.iter().cloned() {
                    let me = me.clone();
                    let label = if r.duration_ms > 0 {
                        format!("{} · {}", r.name, clock(r.duration_ms))
                    } else {
                        r.name.clone()
                    };
                    menu = menu.item(PopupMenuItem::new(label).checked(r.path == current).on_click(move |_, _, cx| {
                        let r = r.clone();
                        let _ = me.update(cx, |this, cx| this.hl_choose(r, cx));
                    }));
                }
                let me = me.clone();
                menu.separator().item(PopupMenuItem::new("Other file…").on_click(move |_, _, cx| {
                    let _ = me.update(cx, |this, cx| this.hl_pick_file(cx));
                }))
            });
        let recording_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(70.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Recording"))
            .child(picker)
            .child(ui::info(
                "hl-recording-info",
                "Recordings with a chat log or markers from going live give the best results. Others still find loud moments and keywords.",
            ));

        // the kinds, each a chip with how many it finds
        let read = self.highlights.read.as_ref();
        let has = |k: Found| -> bool {
            let Some(r) = read else { return true };
            match k {
                Found::Chat => r.log.as_ref().is_some_and(|l| l.chat_read),
                Found::Loud => r.log.as_ref().is_some_and(|l| !l.loudness.is_empty()) || !r.level.is_empty(),
                Found::Keyword => !r.words.is_empty(),
                Found::Marker => !r.markers.is_empty(),
            }
        };
        let mut chips = div().flex().flex_wrap().gap(px(6.));
        for (n, k) in Found::ALL.into_iter().enumerate() {
            let usable = has(k);
            let on = usable && self.highlights.opts.kinds[n];
            let now = std::time::Instant::now();
            let lit = ui::motion::remembered(&ElementId::from(("hl-chip-lit", n)), if on { 1.0 } else { 0.0 }, now);
            let t = lit.value(now);
            let tip = match (k, usable) {
                (Found::Chat, false) => {
                    "No chat log: this recording wasn't made while live in Lightair, or no chat was read."
                }
                (Found::Keyword, false) => "No words yet: transcribe the recording in the Words panel.",
                (Found::Marker, false) => "No markers were set while it recorded (⌘M while live).",
                (Found::Chat, _) => "Spikes in messages per minute.",
                (Found::Loud, _) => "Sound well above the stream's average: laughing, shouting.",
                (Found::Keyword, _) => "Words from Tune, heard in the transcript.",
                (Found::Marker, _) => "The markers set while live.",
            };
            chips = chips.child(
                div()
                    .id(("hl-chip", n))
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(ui::motion::mix_color(tok::border(), kind_colour(k), t))
                    .bg(tok::bg_raised())
                    .text_size(px(12.))
                    .text_color(if on { tok::text() } else { tok::text_secondary() })
                    .when(!usable, |d| d.opacity(0.45))
                    .when(usable, |d| d.cursor_pointer())
                    .child(ui::icon(kind_icon(k)).size(px(12.)).text_color(ui::motion::mix_color(
                        tok::text_tertiary(),
                        kind_colour(k),
                        t,
                    )))
                    .child(k.name())
                    .when(usable, |d| d.child(mono(self.highlights.counts[n].to_string(), 10., tok::text_tertiary())))
                    .child(ui::motion::ticking(lit.moving(now)))
                    .tooltip(ui::tip(tip))
                    .when(usable, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.highlights.opts.kinds[n] = !this.highlights.opts.kinds[n];
                            this.hl_moments();
                            this.hl_stills(cx);
                            cx.notify();
                        }))
                    }),
            );
        }

        // Tune: one closed line; open, the keywords and the sensitivity
        let open = self.highlights.tune;
        let now = std::time::Instant::now();
        let turn = ui::motion::remembered(&ElementId::from("hl-tune-turn"), if open { 1.0 } else { 0.0 }, now);
        let kw = self.highlights.keywords.len();
        let summary = format!(
            "· {kw} keyword{} · sensitivity {}%",
            if kw == 1 { "" } else { "s" },
            (self.highlights.opts.sensitivity * 100.0).round() as u32
        );
        let tune_line = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("hl-tune")
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .child(ui::disclosure(turn.value(now)).size(px(12.)).text_color(tok::text_tertiary()))
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Tune"))
                    .child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child(summary))
                    .child(ui::motion::ticking(turn.moving(now)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.highlights.tune = !this.highlights.tune;
                        cx.notify();
                    })),
            )
            .child(ui::info("hl-tune-info", "Keywords to listen for, and how strong a moment must be to count."));
        let mut tags = div().flex().flex_wrap().gap(px(6.));
        for (n, k) in self.highlights.keywords.iter().enumerate() {
            tags = tags.child(
                div()
                    .h(px(24.))
                    .pl_2()
                    .pr_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(12.))
                    .bg(tok::bg_selected())
                    .text_size(px(12.))
                    .child(k.clone())
                    .child(
                        div()
                            .id(("hl-kw-x", n))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|d| d.bg(tok::bg_raised()))
                            .child(ui::icon("x").size(px(10.)).text_color(tok::text_secondary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if n < this.highlights.keywords.len() {
                                    this.highlights.keywords.remove(n);
                                    this.hl_peaks();
                                    this.hl_stills(cx);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        let input = self.highlights.keyword_input.clone();
        let sens = self.highlights.opts.sensitivity;
        let sensitivity = self.number(
            SharedString::from("hl-sensitivity"),
            "Sensitivity",
            sens * 100.0,
            format!("{}%", (sens * 100.0).round() as u32),
            1.0,
            5.0,
            Some(60.0),
            Rc::new(|this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.highlights.opts.sensitivity = (v / 100.0).clamp(0.0, 1.0);
                this.hl_moments();
                this.hl_stills(cx);
                cx.notify();
            }),
            cx,
        );
        let tune_body = div()
            .flex()
            .flex_col()
            .gap_2()
            .pl(px(18.))
            .child(tags)
            .children(input.map(|i| div().child(TextInput::new(&i).xsmall())))
            .child(sensitivity);
        let tune = ui::motion::reveal("hl-tune-body", 10., open, move || tune_body);

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(tok::border())
            .child(recording_row)
            .child(chips)
            .child(tune_line)
            .child(tune)
            .child(self.hl_strip(cx))
    }

    /// The chat and the sound over the whole recording, the moments found ticked by kind.
    fn hl_strip(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let h = &self.highlights;
        let mut strip = div()
            .id("hl-strip")
            .relative()
            .h(px(44.))
            .flex()
            .items_end()
            .justify_between()
            .px_1()
            .py_1()
            .rounded(px(6.))
            .bg(tok::bg_app())
            .border_1()
            .border_color(tok::border())
            .overflow_hidden();
        let Some(read) = &h.read else { return strip };
        let dur = read.duration_ms.max(1);
        let chat: Vec<f32> = read.log.as_ref().map(|l| l.chat.iter().map(|c| *c as f32).collect()).unwrap_or_default();
        let level = read.log.as_ref().map(|l| l.loudness.as_slice()).filter(|l| !l.is_empty()).unwrap_or(&read.level);
        let chat = moments::activity(&chat, BARS, 0.0);
        // (the sound from 40 dB under its loudest)
        let top = level.iter().fold(moments::FLOOR_DB, |m, v| m.max(*v));
        let sound = moments::activity(level, BARS, top - 40.0);
        let shown: Vec<&Moment> = h.moments.iter().filter(|m| !m.kinds.is_empty()).collect();
        for b in 0..BARS {
            let v = chat.get(b).copied().unwrap_or(0.0).max(sound.get(b).copied().unwrap_or(0.0) * 0.8);
            let (a, z) = (b as u64 * dur / BARS as u64, (b as u64 + 1) * dur / BARS as u64);
            let hit = shown.iter().find(|m| m.in_ms < z && m.out_ms > a);
            strip = strip.child(
                div()
                    .w(px(3.))
                    .h(px(4.0 + 30.0 * v))
                    .rounded(px(1.))
                    .flex_none()
                    .bg(hit.map_or(tok::border_strong(), |m| kind_colour(m.kinds[0]))),
            );
        }
        for m in shown.iter().take(30) {
            let peak = m.peak_ms;
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("hl-tick-{peak}")))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(peak as f32 / dur as f32))
                    .w(px(2.))
                    .bg(kind_colour(m.kinds[0]))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.highlights.picked = Some(peak);
                        cx.notify();
                    })),
            );
        }
        strip
    }

    fn hl_list_head(&self, cx: &mut Context<Self>) -> Div {
        let n = self.highlights.moments.len();
        let title = if self.highlights.read.is_none() {
            String::new()
        } else if n == 1 {
            "Found 1 moment".to_string()
        } else {
            format!("Found {n} moments")
        };
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .child(div().flex_1().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(self.segmented(
                "hl-sort".into(),
                &[("Strongest", false), ("Time", true)],
                self.highlights.by_time,
                |this, v, cx| {
                    this.highlights.by_time = v;
                    cx.notify();
                },
                cx,
            ))
    }

    fn hl_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let h = &self.highlights;
        if let Some(r) = &h.reading {
            let done = r.progress.load(Ordering::Relaxed) as f32 / 1000.0;
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p_4()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::text_tertiary())
                        .child("FINDING MOMENTS"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.))
                        .child(div().flex_1().child("Listening for loud moments"))
                        .child(mono(format!("{}%", (done * 100.0).round() as u32), 11., tok::text_secondary())),
                )
                .child(
                    div()
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(tok::border_strong())
                        .child(div().h_full().w(relative(done.clamp(0.0, 1.0))).rounded(px(2.)).bg(tok::text())),
                )
                .into_any_element();
        }
        if let Some(p) = &h.problem {
            return div().flex_1().min_h_0().p_4().child(line(p.clone())).into_any_element();
        }
        if h.read.is_some() && h.moments.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .px_4()
                .py_6()
                .child(ui::icon("search").size(px(20.)).text_color(tok::text_tertiary()))
                .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("No moments found"))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child("Nothing stood out at this sensitivity."),
                )
                .when(h.opts.sensitivity < 1.0, |d| {
                    d.child(Button::new("hl-raise").label("Raise sensitivity").small().outline().on_click(cx.listener(
                        |this, _, _, cx| {
                            let s = &mut this.highlights.opts.sensitivity;
                            *s = (*s + 0.2).min(1.0);
                            this.hl_moments();
                            this.hl_stills(cx);
                            cx.notify();
                        },
                    )))
                })
                .into_any_element();
        }
        let mut list = div().flex().flex_col();
        for m in self.hl_listed() {
            list = list.child(self.hl_row(&m, cx));
        }
        div().id("hl-list").flex_1().min_h_0().scroll_y("hl-list").child(list).into_any_element()
    }

    fn hl_row(&self, m: &Moment, cx: &mut Context<Self>) -> Div {
        let h = &self.highlights;
        let peak = m.peak_ms;
        let checked = h.checked.contains(&peak);
        let picked = h.picked == Some(peak);
        let (a, b) = self.hl_range(m);
        let now = std::time::Instant::now();
        let tick = ui::motion::remembered(
            &ElementId::from(SharedString::from(format!("hl-check-{peak}"))),
            if checked { 1.0 } else { 0.0 },
            now,
        );
        let t = tick.value(now);
        let check = div()
            .id(SharedString::from(format!("hl-check-{peak}")))
            .size(px(16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(ui::motion::mix_color(tok::border_strong(), tok::text(), t))
            .bg(tok::text().opacity(t))
            .cursor_pointer()
            .when(checked, |d| d.child(ui::icon("check").size(px(11.)).text_color(tok::text_inverse())))
            .child(ui::motion::ticking(tick.moving(now)))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if !this.highlights.checked.remove(&peak) {
                    this.highlights.checked.insert(peak);
                }
                cx.notify();
            }));
        let still = div()
            .w(px(72.))
            .h(px(40.))
            .flex_none()
            .rounded(px(4.))
            .overflow_hidden()
            .bg(tok::bg_raised())
            .when_some(h.stills.get(&peak).cloned(), |d, s| d.child(img(s).size_full().object_fit(ObjectFit::Cover)));
        let mut badges = div().flex().flex_none().gap(px(3.));
        for k in &m.kinds {
            badges = badges.child(
                div()
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .bg(tok::wash_faint())
                    .child(ui::icon(kind_icon(*k)).size(px(11.)).text_color(kind_colour(*k))),
            );
        }
        let score = (m.strength * 100.0).round() as u32;
        let strength = div()
            .id(SharedString::from(format!("hl-strength-{peak}")))
            .w(px(28.))
            .flex_none()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(3.))
            .child(mono(score.to_string(), 10., tok::text_secondary()))
            .child(
                div()
                    .w(px(28.))
                    .h(px(3.))
                    .rounded(px(2.))
                    .bg(tok::border_strong())
                    .child(div().h_full().w(relative(m.strength.clamp(0.0, 1.0))).rounded(px(2.)).bg(tok::ok())),
            )
            .tooltip(ui::tip("How strong the moment is"));
        let row = div()
            .id(SharedString::from(format!("hl-row-{peak}")))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(6.))
            .min_h(px(52.))
            .cursor_pointer()
            .when(picked, |d| d.bg(tok::bg_selected()))
            .when(!picked, |d| d.hover(|d| d.bg(tok::wash_faint())))
            .child(check)
            .child(still)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div().flex().items_center().gap(px(6.)).child(mono(clock(peak), 12., tok::text())).child(mono(
                            clock(b - a),
                            11.,
                            tok::text_tertiary(),
                        )),
                    )
                    .child(
                        div().text_size(px(11.)).text_color(tok::text_secondary()).truncate().child(m.reason.clone()),
                    ),
            )
            .child(badges)
            .child(strength)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.highlights.picked = if this.highlights.picked == Some(peak) { None } else { Some(peak) };
                cx.notify();
            }));
        let mut out = div().flex().flex_col().child(row);
        if picked {
            out = out.child(self.hl_trim(m, cx));
        }
        out
    }

    /// The picked moment's trim: its range on a bar a little wider, white handles to drag, the
    /// peak in amber.
    fn hl_trim(&self, m: &Moment, cx: &mut Context<Self>) -> Div {
        let peak = m.peak_ms;
        let dur = self.highlights.read.as_ref().map_or(m.out_ms, |r| r.duration_ms).max(m.out_ms);
        let span = (m.in_ms.saturating_sub(15_000), (m.out_ms + 15_000).min(dur));
        let span = self.highlights.drag.filter(|d| d.moment == peak).map_or(span, |d| d.span);
        let (a, b) = self.hl_range(m);
        let w = (span.1 - span.0).max(1) as f32;
        let at = |t: u64| (t.saturating_sub(span.0)) as f32 / w;
        let bar = self.highlights.bar.clone();
        let handle = |out: bool| {
            div()
                .id(if out { "hl-trim-out" } else { "hl-trim-in" })
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(10.))
                .when(!out, |d| d.left(px(-5.)))
                .when(out, |d| d.right(px(-5.)))
                .cursor_col_resize()
                .child(div().mx_auto().w(px(3.)).h_full().rounded(px(1.)).bg(rgb(0xFFFFFF)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.highlights.drag = Some(TrimDrag { moment: peak, out, span });
                        cx.stop_propagation();
                    }),
                )
        };
        let range = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(at(a)))
            .w(relative((b - a) as f32 / w))
            .rounded(px(3.))
            .bg(tok::info().opacity(0.25))
            .child(handle(false))
            .child(handle(true));
        let track = div()
            .id("hl-trim-bar")
            .relative()
            .h(px(22.))
            .rounded(px(4.))
            .bg(tok::bg_app())
            .child(
                canvas(
                    move |bounds, _, _| bar.set((f32::from(bounds.origin.x), f32::from(bounds.size.width))),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(range)
            .child(div().absolute().top_0().bottom_0().left(relative(at(peak))).w(px(2.)).bg(tok::warn()))
            .on_mouse_move(
                cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.hl_trim_move(f32::from(ev.position.x), cx)),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.hl_trim_end(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.hl_trim_end(cx)));
        div().flex().flex_col().gap(px(6.)).pl(px(36.)).pr_3().pb(px(10.)).bg(tok::bg_selected()).child(track).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(mono(format!("In {}", clock(a)), 10., tok::text_secondary()))
                .child(div().flex_1())
                .child(mono(format!("Out {}", clock(b)), 10., tok::text_secondary()))
                .child(ui::info(
                    "hl-trim-info",
                    "Drag the white handles to trim. The amber line is the peak the moment was found at.",
                )),
        )
    }

    fn hl_trim_move(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(d) = self.highlights.drag else { return };
        let Some(m) = self.highlights.moments.iter().find(|m| m.peak_ms == d.moment).cloned() else { return };
        let (left, width) = self.highlights.bar.get();
        if width <= 0.0 {
            return;
        }
        let f = ((x - left) / width).clamp(0.0, 1.0);
        let t = d.span.0 + ((d.span.1 - d.span.0) as f32 * f) as u64;
        // to the second, and at least two seconds long
        let t = (t + 500) / 1000 * 1000;
        let (a, b) = self.hl_range(&m);
        let r = if d.out { (a, t.max(a + 2_000)) } else { (t.min(b.saturating_sub(2_000)), b) };
        if r != (a, b) {
            self.highlights.trims.insert(d.moment, r);
            cx.emit(Tick::Highlights);
        }
    }

    fn hl_trim_end(&mut self, cx: &mut Context<Self>) {
        if self.highlights.drag.take().is_some() {
            cx.notify();
        }
    }

    fn hl_footer(&self, cx: &mut Context<Self>) -> Div {
        let n = self.highlights.checked.len();
        let shorts = self.highlights.shorts;
        let label = match (n, shorts) {
            (1, false) => "Make 1 clip".to_string(),
            (1, true) => "Make 1 short".to_string(),
            (n, false) => format!("Make {n} clips"),
            (n, true) => format!("Make {n} shorts"),
        };
        let words = self.highlights.read.as_ref().is_some_and(|r| !r.words.is_empty());
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py(px(10.))
            .border_t_1()
            .border_color(tok::border())
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).whitespace_nowrap().child(format!("{n} selected")))
            .child(div().flex_1())
            .child(self.segmented(
                "hl-shape".into(),
                &[("Clips", false), ("Shorts 9:16", true)],
                shorts,
                |this, v, cx| {
                    this.highlights.shorts = v;
                    cx.notify();
                },
                cx,
            ))
            .child(ui::info(
                "hl-shape-info",
                if words {
                    "Clips cut each moment to its own canvas in this project. Shorts also make it vertical, with captions."
                } else {
                    "Clips cut each moment to its own canvas in this project. Shorts also make it vertical."
                },
            ))
            .child(
                Button::new("hl-make")
                    .label(label)
                    .small()
                    .primary()
                    .disabled(n == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Err(e) = this.hl_make(cx) {
                            this.note = Some(e.into());
                            cx.notify();
                        }
                    })),
            )
    }

    /// What the panel shows, for the Remote API.
    pub(super) fn highlights_json(&self) -> serde_json::Value {
        let h = &self.highlights;
        let kinds = |m: &Moment| m.kinds.iter().map(|k| format!("{k:?}").to_lowercase()).collect::<Vec<_>>();
        serde_json::json!({
            "recording": h.source.as_ref().map(|s| s.path.to_string_lossy().into_owned()),
            "reading": h.reading.is_some(),
            "problem": h.problem,
            "log": h.read.as_ref().map(|r| r.log.is_some()),
            "keywords": h.keywords,
            "sensitivity": h.opts.sensitivity,
            "kinds": Found::ALL.iter().zip(h.opts.kinds).filter(|(_, on)| *on).map(|(k, _)| format!("{k:?}").to_lowercase()).collect::<Vec<_>>(),
            "counts": Found::ALL.iter().zip(h.counts).map(|(k, n)| (format!("{k:?}").to_lowercase(), serde_json::json!(n))).collect::<serde_json::Map<_, _>>(),
            "moments": self.hl_listed().iter().map(|m| {
                let (a, b) = self.hl_range(m);
                serde_json::json!({
                    "peak_ms": m.peak_ms,
                    "in_ms": a,
                    "out_ms": b,
                    "strength": (m.strength * 100.0).round(),
                    "kinds": kinds(m),
                    "reason": m.reason,
                    "checked": h.checked.contains(&m.peak_ms),
                })
            }).collect::<Vec<_>>(),
            "made": h.made,
        })
    }

    /// `editor.highlights.find`: a recording looked at (`path`; else the one shown), with
    /// `keywords`, `sensitivity` (0 to 1) and `kinds` (chat, loud, keyword, marker) when given.
    pub(super) fn api_highlights_find(&mut self, p: &serde_json::Value, cx: &mut Context<Self>) -> Result<(), String> {
        if let Some(k) = p.get("keywords").and_then(|v| v.as_array()) {
            self.highlights.keywords =
                k.iter().filter_map(|v| v.as_str().map(|s| s.trim().to_string())).filter(|s| !s.is_empty()).collect();
        }
        if let Some(s) = p.get("sensitivity").and_then(|v| v.as_f64()) {
            self.highlights.opts.sensitivity = (s as f32).clamp(0.0, 1.0);
        }
        if let Some(k) = p.get("kinds").and_then(|v| v.as_array()) {
            let named: Vec<&str> = k.iter().filter_map(|v| v.as_str()).collect();
            for (n, kind) in Found::ALL.iter().enumerate() {
                self.highlights.opts.kinds[n] = named.iter().any(|s| s.eq_ignore_ascii_case(&format!("{kind:?}")));
            }
        }
        let list = self.hl_list();
        self.highlights.recordings = Some(list.clone());
        let rec = match p.get("path").and_then(|v| v.as_str()) {
            Some(path) => {
                let path = PathBuf::from(path);
                if !path.is_file() {
                    return Err(format!("no file at {}", path.display()));
                }
                list.into_iter().find(|r| r.path == path).unwrap_or_else(|| Recording {
                    name: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    path,
                    duration_ms: 0,
                    item: None,
                    markers: Vec::new(),
                })
            }
            None => {
                self.highlights.source.clone().or_else(|| list.first().cloned()).ok_or("no recording to look at")?
            }
        };
        self.hl_choose(rec, cx);
        Ok(())
    }

    /// `editor.highlights.make`: the moments given (`peaks`: their peak_ms; else those checked)
    /// made into clips, or vertical shorts (`shorts`).
    pub(super) fn api_highlights_make(
        &mut self,
        p: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        if self.highlights.reading.is_some() {
            return Err("still finding moments".into());
        }
        if let Some(peaks) = p.get("peaks").and_then(|v| v.as_array()) {
            self.highlights.checked = peaks.iter().filter_map(|v| v.as_u64()).collect();
        }
        if let Some(s) = p.get("shorts").and_then(|v| v.as_bool()) {
            self.highlights.shorts = s;
        }
        self.hl_make(cx)
    }
}
