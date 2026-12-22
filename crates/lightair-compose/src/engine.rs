//! Compositions stepped frame by frame in Lightair's Chromium ([`lightair_web::Page::open_stepped`]).
//!
//! How a frame is known to be right: each page is the harness (`server::harness`): the
//! composition in a frame of its own size, and under it a strip of pixels (cropped off) that
//! shows the number of the last seek done. Seeks run in order, one each animation frame, and a
//! seek's number is drawn in the same task as its last change to the page (or, when it waited for
//! something to load, with the next seek held back a frame), and nothing changes the page while
//! the strip shows n (the frame between frames that fresh layers need shows 0). So any painted
//! frame whose strip shows seek n holds exactly seek n's picture, even where Chromium paints
//! some commits and not others. Lightair sends begin frames while seeks are
//! waiting and reads the strip of every paint: no console round trip, and several seeks can be
//! queued at once (each begin frame then paints one), with every frame still checked.
//!
//! Threading: Chromium runs on the thread that calls [`lightair_web::pump`] (the main thread).
//! Everything here may be called from any other thread and blocks it until the frame is painted.
//! Never call it from the pumping thread: nothing would pump.

use crate::server::{self, BITS, CELL, STRIP};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Seek numbers go round at 2^24 (the strip's bits); 0 is never used.
const SEQ_MASK: u32 = (1 << BITS) - 1;
/// A frame that isn't painted in this long fails (the page's own gates give up at 30 s).
const FRAME_LIMIT: Duration = Duration::from_secs(40);
/// How long a page may take to load.
const LOAD_LIMIT: Duration = Duration::from_secs(60);
/// Paints in a row that show nothing new before begin frames slow down (the page is waiting
/// for something to load: it says when it's ready).
const IDLE_PAINTS: u32 = 3;

/// What's rendered: a composition, its size and its values.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    /// The composition's folder.
    pub folder: PathBuf,
    /// The page inside it ("index.html").
    pub index: String,
    /// Its own size in CSS pixels (its root's `data-width`, `data-height`).
    pub css_size: (u32, u32),
    /// Its frame rate (numerator, denominator): videos inside it fetch the frames ahead at it.
    pub fps: (u32, u32),
    /// Values for its variables (over its defaults).
    pub values: BTreeMap<String, serde_json::Value>,
    /// Where `Date` starts (ms since 1970): the same for every page of a render.
    pub epoch_ms: i64,
    /// Every frame drawn on layers made anew (the composition is hidden for one frame between
    /// frames): Chromium keeps a layer's raster scale and tiles from frame to frame, so a scaled
    /// layer's edges and text can come out a little different depending on the frames before.
    /// Costs a begin frame a frame. On by default; previews may turn it off.
    pub fresh: bool,
}

impl Spec {
    pub fn new(folder: impl Into<PathBuf>, css_size: (u32, u32)) -> Spec {
        Spec {
            folder: folder.into(),
            index: "index.html".into(),
            css_size,
            fps: (30, 1),
            values: BTreeMap::new(),
            epoch_ms: default_epoch(),
            fresh: true,
        }
    }
}

/// Today's midnight (UTC), in ms: what compositions' clocks start at by default.
pub fn default_epoch() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64;
    now - now % 86_400_000
}

/// A rendered frame: premultiplied RGBA8, `size.0 * size.1 * 4` bytes.
#[derive(Clone)]
pub struct Frame {
    pub size: (u32, u32),
    pub rgba: Arc<[u8]>,
}

/// What the page says about itself once loaded.
#[derive(Debug, Clone, Default)]
pub struct Info {
    /// Its root's `data-composition-id`.
    pub id: String,
    /// Its root's `data-width`, `data-height` (0: not said).
    pub width: f64,
    pub height: f64,
    /// Its length in seconds: the root's `data-duration`, else the end of its last timed element
    /// or timeline.
    pub duration: f64,
    /// Its root's `data-fps` (0: not said).
    pub fps: f64,
    /// The GSAP timelines it registered.
    pub timelines: Vec<String>,
    /// What it said as it loaded (a gate that never opened, a video that didn't read).
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Chromium isn't bundled with this copy of Lightair (run from inside Lightair.app).
    NoChromium,
    /// The local server didn't start.
    Server(String),
    /// The page didn't load.
    Load(String),
    /// A frame failed: a gate that never opened (named), or no paint came.
    Frame { time_s: f64, message: String },
    /// The renderer was closed.
    Closed,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoChromium => write!(f, "Chromium isn't here: run Lightair's own copy (inside Lightair.app)"),
            Error::Server(e) => write!(f, "the composition server didn't start: {e}"),
            Error::Load(e) => write!(f, "the composition didn't load: {e}"),
            Error::Frame { time_s, message } => write!(f, "the frame at {time_s:.3} s failed: {message}"),
            Error::Closed => write!(f, "the renderer was closed"),
        }
    }
}

impl std::error::Error for Error {}

type Reply = Result<Vec<u8>, String>;

struct Job {
    seq: u32,
    time_s: f64,
    tx: Sender<Reply>,
    /// Its seek was sent to the page.
    sent: bool,
    since: Instant,
    /// Its first paint, kept while a second is awaited (pages not in a deterministic process).
    first: Option<Vec<u8>>,
}

struct State {
    loaded: Option<Result<Info, String>>,
    opened: Instant,
    warnings: Vec<String>,
    next_seq: u32,
    /// Seeks asked for, in the order the page does them.
    queue: VecDeque<Job>,
    /// A begin frame sent and not painted yet: when.
    in_flight: Option<Instant>,
    last_kick: Instant,
    /// Paints in a row that showed nothing new.
    idle: u32,
    /// Frames the page said failed (seek number → why).
    errors: HashMap<u32, String>,
    /// Paints and begin frames so far.
    paints: u64,
    begin_frames: u64,
    /// Time from begin frames to their paints, and spent in paints here.
    waited: Duration,
    handling: Duration,
    /// Questions asked of the page ([`Renderer::which`]), by number, and the next number.
    asks: HashMap<u32, Sender<String>>,
    next_ask: u32,
}

/// One stepped page and the seeks it's doing.
struct Driver {
    page: OnceLock<lightair_web::Page>,
    /// Frames taken from a seek's second paint (see `on_paint`).
    confirm: bool,
    size: (u32, u32),
    st: Mutex<State>,
    loaded_cv: Condvar,
}

fn seq_le(a: u32, b: u32) -> bool {
    (b.wrapping_sub(a) & SEQ_MASK) < (1 << (BITS - 1))
}

/// The strip under a paint: the seek number it shows, and whether that seek failed.
fn read_probe(bgra: &[u8], width: u32, frame_height: u32) -> Option<(u32, bool)> {
    let y = (frame_height + STRIP / 2) as usize;
    let w = width as usize;
    let at = |cell: u32| -> Option<[u8; 4]> {
        let x = (cell * CELL + CELL / 2) as usize;
        let i = (y * w + x) * 4;
        bgra.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    };
    // BGRA: the red marker, then the blue one
    let red = at(BITS + 1)?;
    let blue = at(BITS + 2)?;
    if !(red[2] > 200 && red[1] < 60 && red[0] < 60 && blue[0] > 200 && blue[1] < 60 && blue[2] < 60) {
        return None;
    }
    let mut seq = 0u32;
    for i in 0..BITS {
        if at(i)?[1] > 127 {
            seq |= 1 << i;
        }
    }
    Some((seq, at(BITS)?[1] > 127))
}

/// BGRA to RGBA, in place.
fn to_rgba(mut v: Vec<u8>) -> Vec<u8> {
    for p in v.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    v
}

impl Driver {
    fn kick(&self, st: &mut State) {
        let Some(page) = self.page.get() else { return };
        page.repaint();
        page.begin_frame();
        st.begin_frames += 1;
        let now = Instant::now();
        st.in_flight = Some(now);
        st.last_kick = now;
    }

    fn send_seek(&self, job: &mut Job) {
        if let Some(page) = self.page.get() {
            page.eval(&format!("__lh.seek({},{})", job.time_s, job.seq));
            job.sent = true;
            job.since = Instant::now();
        }
    }

    fn take_seq(st: &mut State) -> u32 {
        let s = st.next_seq;
        st.next_seq = (st.next_seq + 1) & SEQ_MASK;
        if st.next_seq == 0 {
            st.next_seq = 1;
        }
        s
    }

    fn submit(&self, time_s: f64) -> Receiver<Reply> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut st = self.st.lock();
        let seq = Self::take_seq(&mut st);
        let mut job = Job { seq, time_s, tx, sent: false, since: Instant::now(), first: None };
        match &st.loaded {
            Some(Ok(_)) => {
                self.send_seek(&mut job);
                st.queue.push_back(job);
                if st.in_flight.is_none() {
                    st.idle = 0;
                    self.kick(&mut st);
                }
            }
            Some(Err(e)) => {
                let _ = job.tx.send(Err(e.clone()));
            }
            None => st.queue.push_back(job),
        }
        rx
    }

    fn queued(&self) -> usize {
        self.st.lock().queue.len()
    }

    /// A paint (Chromium's thread).
    fn on_paint(&self, bgra: &[u8], width: u32, height: u32) {
        let entered = Instant::now();
        let mut st = self.st.lock();
        if let Some(t) = st.in_flight {
            st.waited += entered - t;
        }
        st.in_flight = None;
        st.paints += 1;
        if (width, height) != (self.size.0, self.size.1 + STRIP) {
            if !st.queue.is_empty() {
                self.kick(&mut st);
            }
            return;
        }
        let mut progress = false;
        // (0: no seek's picture, a page between frames)
        if let Some((shown, failed)) = read_probe(bgra, width, self.size.1).filter(|(shown, _)| *shown != 0) {
            // seeks before the one shown that never showed: asked for again (or, when a first
            // paint of one is kept, that paint taken)
            let mut missed = Vec::new();
            while let Some(front) = st.queue.front() {
                if !front.sent || !seq_le(front.seq, shown) {
                    break;
                }
                let mut job = st.queue.pop_front().expect("front");
                if job.seq != shown {
                    match job.first.take() {
                        Some(frame) => {
                            progress = true;
                            let _ = job.tx.send(Ok(frame));
                        }
                        None => missed.push(job),
                    }
                    continue;
                }
                progress = true;
                if failed {
                    let why = st.errors.remove(&job.seq).unwrap_or_else(|| "the page failed the frame".into());
                    let _ = job.tx.send(Err(why));
                    break;
                }
                let frame = bgra[..width as usize * self.size.1 as usize * 4].to_vec();
                // Outside a deterministic process Chromium may draw before every tile is
                // rasterised: the frame is taken from the seek's second paint (nothing changes
                // the page between them), its first kept in case no second comes.
                if self.confirm && job.first.is_none() {
                    job.first = Some(frame);
                    st.queue.push_front(job);
                } else {
                    let _ = job.tx.send(Ok(frame));
                }
                break;
            }
            for mut job in missed {
                tracing::debug!(seq = job.seq, shown, "a seek never showed: asked for again");
                job.seq = Self::take_seq(&mut st);
                self.send_seek(&mut job);
                st.queue.push_back(job);
            }
        }
        st.idle = if progress { 0 } else { st.idle + 1 };
        st.handling += entered.elapsed();
        if st.queue.iter().any(|j| j.sent) && st.idle < IDLE_PAINTS {
            self.kick(&mut st);
        }
    }

    /// A message from the page (Chromium's thread).
    fn on_message(&self, m: String) {
        let mut st = self.st.lock();
        if let Some(json) = m.strip_prefix("loaded:") {
            let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
            let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
            let info = Info {
                id: v.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
                width: f("width"),
                height: f("height"),
                duration: f("duration"),
                fps: f("fps"),
                timelines: v
                    .get("timelines")
                    .and_then(|t| t.as_array())
                    .map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect())
                    .unwrap_or_default(),
                warnings: st.warnings.clone(),
            };
            tracing::debug!(
                id = info.id,
                duration = info.duration,
                ms = st.opened.elapsed().as_millis() as u64,
                "composition loaded"
            );
            st.loaded = Some(Ok(info));
            let mut queue = std::mem::take(&mut st.queue);
            for job in queue.iter_mut() {
                self.send_seek(job);
            }
            st.queue = queue;
            if !st.queue.is_empty() {
                st.idle = 0;
                self.kick(&mut st);
            }
            self.loaded_cv.notify_all();
        } else if let Some(e) = m.strip_prefix("failed:") {
            self.fail(&mut st, e.to_string());
        } else if let Some(n) = m.strip_prefix("ready:") {
            let _ = n;
            st.idle = 0;
            if st.in_flight.is_none() && !st.queue.is_empty() {
                self.kick(&mut st);
            }
        } else if let Some(rest) = m.strip_prefix("error:") {
            if let Some((n, why)) = rest.split_once(':')
                && let Ok(n) = n.parse::<u32>()
            {
                st.errors.insert(n, why.to_string());
            }
        } else if let Some(rest) = m.strip_prefix("which:") {
            if let Some((n, json)) = rest.split_once(':')
                && let Ok(n) = n.parse::<u32>()
                && let Some(tx) = st.asks.remove(&n)
            {
                let _ = tx.send(json.to_string());
            }
        } else if let Some(w) = m.strip_prefix("warn:") {
            tracing::warn!(warning = w, "composition");
            if st.warnings.len() < 50 {
                st.warnings.push(w.to_string());
            }
        }
    }

    fn fail(&self, st: &mut State, why: String) {
        st.loaded = Some(Err(why.clone()));
        for job in st.queue.drain(..) {
            let _ = job.tx.send(Err(why.clone()));
        }
        self.loaded_cv.notify_all();
    }

    /// Called by threads waiting on this page every few ms: begin frames again where a paint
    /// never came, or the page was waiting; frames and loads that took too long fail.
    fn tick(&self) {
        let mut st = self.st.lock();
        if st.loaded.is_none() {
            if st.opened.elapsed() > LOAD_LIMIT {
                self.fail(&mut st, format!("it didn't load in {} s", LOAD_LIMIT.as_secs()));
            }
            return;
        }
        let now = Instant::now();
        while let Some(front) = st.queue.front()
            && front.sent
            && now - front.since > FRAME_LIMIT
        {
            let job = st.queue.pop_front().expect("front");
            let _ = job.tx.send(Err(format!("no picture came in {} s", FRAME_LIMIT.as_secs())));
        }
        if st.queue.is_empty() {
            return;
        }
        let stalled = st.in_flight.is_some_and(|t| now - t > Duration::from_millis(500));
        let waiting = st.in_flight.is_none() && now - st.last_kick > Duration::from_millis(15);
        if stalled || waiting {
            self.kick(&mut st);
        }
    }
}

/// A frame asked for and not taken yet ([`Renderer::request`]).
pub struct Pending {
    time_s: f64,
    rx: Receiver<Reply>,
}

impl Pending {
    pub fn time_s(&self) -> f64 {
        self.time_s
    }

    /// Whether it's painted (taking it won't wait).
    pub fn is_ready(&self) -> bool {
        !self.rx.is_empty()
    }
}

/// A composition opened in one or more stepped pages, at one size, with one set of values.
pub struct Renderer {
    drivers: Vec<Arc<Driver>>,
    doc: String,
    size: (u32, u32),
    /// The composition's own size (CSS pixels).
    css: (u32, u32),
    /// Seeks queued on a page at once.
    depth: usize,
}

impl Renderer {
    /// Opens `spec` in `pages` pages, each painting `size` pixels (the composition scaled to fit
    /// its width). They load in the background; frames asked for meanwhile wait.
    pub fn open(spec: &Spec, size: (u32, u32), pages: usize) -> Result<Renderer, Error> {
        if !lightair_web::available() {
            return Err(Error::NoChromium);
        }
        let server = server::server().map_err(|e| Error::Server(e.to_string()))?;
        let mut init = serde_json::Map::new();
        init.insert("values".into(), serde_json::to_value(&spec.values).unwrap_or_default());
        init.insert("fps".into(), (spec.fps.0 as f64 / spec.fps.1.max(1) as f64).into());
        init.insert("epoch_ms".into(), spec.epoch_ms.into());
        // values naming files outside the composition by absolute path may be loaded
        let files = spec
            .values
            .values()
            .filter_map(|v| v.as_str())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file())
            .collect();
        // a widget from a raw take: what it was handed on air, with these values
        let widget = lightair_widgets::take::Recorded::read(&spec.folder)
            .map(|_| lightair_widgets::take::Replay::open(&spec.folder, &spec.values))
            .transpose()
            .map_err(Error::Load)?;
        // (its page is given this server only, as its policy says; it can't go anywhere else either)
        let allow = widget.as_ref().map(|_| lightair_web::PageAllow { owner: "widget".into(), hosts: Vec::new() });
        let doc = server.register(server::Doc {
            folder: spec.folder.clone(),
            index: spec.index.clone(),
            css_size: spec.css_size,
            init,
            files,
            fresh: spec.fresh,
            widget,
        });
        let url = server.harness_url(&doc);
        let zoom = size.0 as f32 / spec.css_size.0.max(1) as f32;
        let drivers = (0..pages.max(1))
            .map(|_| {
                let d = Arc::new(Driver {
                    page: OnceLock::new(),
                    confirm: !lightair_web::deterministic(),
                    size,
                    st: Mutex::new(State {
                        loaded: None,
                        opened: Instant::now(),
                        warnings: Vec::new(),
                        next_seq: 1,
                        queue: VecDeque::new(),
                        in_flight: None,
                        last_kick: Instant::now(),
                        idle: 0,
                        errors: HashMap::new(),
                        paints: 0,
                        begin_frames: 0,
                        waited: Duration::ZERO,
                        handling: Duration::ZERO,
                        asks: HashMap::new(),
                        next_ask: 1,
                    }),
                    loaded_cv: Condvar::new(),
                });
                let weak: Weak<Driver> = Arc::downgrade(&d);
                let sink: lightair_web::FrameSink = Arc::new(move |bgra, w, h| {
                    if let Some(d) = weak.upgrade() {
                        d.on_paint(bgra, w, h);
                    }
                });
                let weak: Weak<Driver> = Arc::downgrade(&d);
                let messages: lightair_web::MessageSink = Arc::new(move |m| {
                    if let Some(d) = weak.upgrade() {
                        d.on_message(m);
                    }
                });
                let audio: lightair_web::AudioSink = Arc::new(|_, _| {});
                let options = lightair_web::PageOptions {
                    url: url.clone(),
                    width: size.0,
                    height: size.1 + STRIP,
                    fps: 60,
                    zoom,
                    css: String::new(),
                    allow: allow.clone(),
                };
                let _ = d.page.set(lightair_web::Page::open_stepped(options, sink, audio, messages));
                d
            })
            .collect();
        Ok(Renderer { drivers, doc, size, css: spec.css_size, depth: 3 })
    }

    /// Seeks queued on each page at once (1: one frame at a time; more lets a page paint one
    /// frame while the next is being sought). 3 by default.
    pub fn set_depth(&mut self, depth: usize) {
        self.depth = depth.max(1);
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn pages(&self) -> usize {
        self.drivers.len()
    }

    /// Paints and begin frames so far over every page, the time from begin frames to their
    /// paints, and the time spent handling paints (on Chromium's thread).
    pub fn stats(&self) -> (u64, u64, Duration, Duration) {
        self.drivers.iter().fold((0, 0, Duration::ZERO, Duration::ZERO), |(p, b, w, h), d| {
            let st = d.st.lock();
            (p + st.paints, b + st.begin_frames, w + st.waited, h + st.handling)
        })
    }

    /// Waits until the first page has loaded: what it says about itself.
    pub fn info(&self) -> Result<Info, Error> {
        let d = &self.drivers[0];
        loop {
            {
                let mut st = d.st.lock();
                if let Some(r) = &st.loaded {
                    return r.clone().map_err(Error::Load);
                }
                d.loaded_cv.wait_for(&mut st, Duration::from_millis(20));
            }
            d.tick();
        }
    }

    fn wait(&self, rx: &Receiver<Reply>, time_s: f64) -> Result<Frame, Error> {
        loop {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(Ok(bgra)) => return Ok(Frame { size: self.size, rgba: to_rgba(bgra).into() }),
                Ok(Err(message)) => return Err(Error::Frame { time_s, message }),
                Err(RecvTimeoutError::Timeout) => self.drivers.iter().for_each(|d| d.tick()),
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Closed),
            }
        }
    }

    /// The timed element that probably changed in `area` (left, top, right, bottom, in this
    /// renderer's pixels) of the frame at `time_s`: the topmost one shown there (its element,
    /// id, box in CSS pixels, start and length, the element hit inside it, others that meet the
    /// area), or `Null` when none is. Seeks the first page there (after the seeks it has).
    pub fn which(&self, time_s: f64, area: (u32, u32, u32, u32)) -> Result<serde_json::Value, Error> {
        let d = &self.drivers[0];
        let k = self.css.0.max(1) as f64 / self.size.0.max(1) as f64;
        let (tx, rx) = crossbeam_channel::bounded(1);
        let id = {
            let mut st = d.st.lock();
            let id = st.next_ask;
            st.next_ask += 1;
            st.asks.insert(id, tx);
            id
        };
        let page = d.page.get().ok_or(Error::Closed)?;
        let (x0, y0, x1, y1) = (area.0 as f64 * k, area.1 as f64 * k, (area.2 + 1) as f64 * k, (area.3 + 1) as f64 * k);
        page.eval(&format!("__lh.which({time_s},{id},[{x0},{y0},{x1},{y1}])"));
        let since = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(json) => return Ok(serde_json::from_str(&json).unwrap_or_default()),
                Err(RecvTimeoutError::Timeout) if since.elapsed() < Duration::from_secs(30) => d.tick(),
                Err(RecvTimeoutError::Timeout) => {
                    d.st.lock().asks.remove(&id);
                    return Err(Error::Frame { time_s, message: "the page didn't say what's there".into() });
                }
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Closed),
            }
        }
    }

    /// The frame at `time_s` (the composition's own time), on the least busy page.
    pub fn frame(&self, time_s: f64) -> Result<Frame, Error> {
        let p = self.request(time_s);
        self.take(p)
    }

    /// Asks for the frame at `time_s` on the least busy page without waiting for it
    /// ([`Renderer::take`] waits).
    pub fn request(&self, time_s: f64) -> Pending {
        let d = self.drivers.iter().min_by_key(|d| d.queued()).expect("a page");
        Pending { time_s, rx: d.submit(time_s) }
    }

    /// Waits for a frame asked for with [`Renderer::request`].
    pub fn take(&self, p: Pending) -> Result<Frame, Error> {
        self.wait(&p.rx, p.time_s)
    }

    /// The frames at `times`, rendered on every page at once and handed to `each` in order
    /// (index, frame). `each` returns false to stop.
    pub fn frames(&self, times: &[f64], mut each: impl FnMut(usize, Result<Frame, Error>) -> bool) {
        // frames done out of order wait here; no page runs further ahead than this
        let window = self.drivers.len() * self.depth * 2;
        let mut pending: Vec<(usize, usize, Receiver<Reply>)> = Vec::new(); // (index, page, receiver)
        let mut done: BTreeMap<usize, Result<Frame, Error>> = BTreeMap::new();
        let mut outstanding = vec![0usize; self.drivers.len()];
        let (mut next, mut delivered) = (0, 0);
        while delivered < times.len() {
            // every page kept `depth` seeks ahead, whichever finished first
            while next < times.len() && next - delivered < window {
                let Some(page) =
                    (0..self.drivers.len()).filter(|&p| outstanding[p] < self.depth).min_by_key(|&p| outstanding[p])
                else {
                    break;
                };
                pending.push((next, page, self.drivers[page].submit(times[next])));
                outstanding[page] += 1;
                next += 1;
            }
            let mut select = crossbeam_channel::Select::new();
            for (_, _, rx) in &pending {
                select.recv(rx);
            }
            match select.ready_timeout(Duration::from_millis(10)) {
                Ok(i) => {
                    let (index, page, rx) = pending.swap_remove(i);
                    outstanding[page] -= 1;
                    let result = match rx.try_recv() {
                        Ok(Ok(bgra)) => Ok(Frame { size: self.size, rgba: to_rgba(bgra).into() }),
                        Ok(Err(message)) => Err(Error::Frame { time_s: times[index], message }),
                        Err(_) => Err(Error::Closed),
                    };
                    done.insert(index, result);
                }
                Err(_) => self.drivers.iter().for_each(|d| d.tick()),
            }
            while let Some(result) = done.remove(&delivered) {
                if !each(delivered, result) {
                    return;
                }
                delivered += 1;
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        for d in &self.drivers {
            let mut st = d.st.lock();
            for job in st.queue.drain(..) {
                let _ = job.tx.send(Err("the renderer was closed".into()));
            }
        }
        if let Ok(s) = server::server() {
            s.unregister(&self.doc);
        }
    }
}

// ---------------------------------------------------------------- pumping

static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Drives Chromium on this thread (the main thread, which must be the one Chromium started on)
/// until `done` says so: for programs without a loop of their own (the render command, the
/// examples). The app pumps from its own loop instead.
pub fn pump_until(done: impl Fn() -> bool) {
    static WAKER: std::sync::Once = std::sync::Once::new();
    WAKER.call_once(|| {
        lightair_web::set_waker(|| {
            *WAKE.0.lock() = true;
            WAKE.1.notify_one();
        })
    });
    while !done() {
        lightair_web::pump();
        let wait = lightair_web::next_pump().min(Duration::from_millis(5));
        let mut woken = WAKE.0.lock();
        if !*woken {
            WAKE.1.wait_for(&mut woken, wait);
        }
        *woken = false;
    }
}
