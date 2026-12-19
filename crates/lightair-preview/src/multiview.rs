//! The multiview: many scenes and sources at once, each in a tile with its name, a tally frame
//! (red: on air, green: cued next) and its sound's meters, under a slim bar with the live and
//! recording times and the clock. One picture per frame at the projector's size, drawn on the
//! compositor's GPU and handed to a preview of its own ([`Multiview::preview`]), whose layer
//! shows it the way a canvas's picture is shown.
//!
//! - **Tiles**: each tile's picture is a preview of the compositor's (`compose`): the program
//!   (the canvas's own frames, no extra drawing), or a scene or a source drawn as a view at the
//!   tile's size. A tap on each preview hands its frames here as they're drawn; the multiview
//!   draws when one comes, at most [`FPS`] a second, scaling each picture into its tile on the
//!   GPU (no pixel crosses to the CPU).
//! - **Labels**: names, numbers, tags and the bar's times are drawn as text (`text::draw`) into
//!   small textures when they change, kept while they're shown.
//! - **Meters**: each tile's sound (the loudest of its tracks; the program: the master), read
//!   from `lightair_host::meters` [`METER_FPS`] times a second while meters show; drawn again
//!   only when a bar moves by a pixel. The clock and the times are drawn again when their text
//!   changes (once a second).
//!
//! With `LIGHTAIR_MULTIVIEW_STATS` set the log says every 5 s how many pictures were drawn and
//! what each cost (this thread's time, and the GPU's).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use lightair_host::buffers::Buffer;
use lightair_model::Id;
use lightair_render::SharedGpu;
use parking_lot::{Condvar, Mutex};

use crate::Preview;
use crate::compose::Ring;

/// Told of each frame a preview shows (on the compositor's thread).
pub(crate) type Tap = Arc<dyn Fn(&Buffer) + Send + Sync>;

/// The most pictures a second the multiview draws (its tiles are drawn at this rate too).
pub const FPS: u32 = 30;
/// How often the meters are read while they show.
const METER_FPS: f64 = 30.0;
/// The longest a picture's GPU work is waited for.
const GPU_WAIT: Duration = Duration::from_secs(1);
/// Label textures kept at most (the least lately used go first).
const TEXTS: usize = 160;

// ---------------------------------------------------------------- what it shows

/// How the tiles are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Grid {
    /// Four tiles, two by two.
    Two,
    /// Nine tiles, three by three.
    Three,
    /// One large tile with four down its right.
    OnePlusFour,
    /// One large tile with eight in a row under it.
    OnePlusEight,
    /// Two large tiles side by side with eight under them, four by two.
    #[default]
    TwoPlusEight,
}

impl Grid {
    pub const ALL: [Grid; 5] = [Grid::Two, Grid::Three, Grid::OnePlusFour, Grid::OnePlusEight, Grid::TwoPlusEight];

    /// Its name, as the settings show it.
    pub fn label(self) -> &'static str {
        match self {
            Grid::Two => "2×2",
            Grid::Three => "3×3",
            Grid::OnePlusFour => "1+4",
            Grid::OnePlusEight => "1+8",
            Grid::TwoPlusEight => "2+8",
        }
    }

    /// As it's saved and named over the API.
    pub fn key(self) -> &'static str {
        match self {
            Grid::Two => "2x2",
            Grid::Three => "3x3",
            Grid::OnePlusFour => "1+4",
            Grid::OnePlusEight => "1+8",
            Grid::TwoPlusEight => "2+8",
        }
    }

    pub fn from_key(key: &str) -> Option<Grid> {
        Grid::ALL.into_iter().find(|g| g.key() == key || g.label() == key)
    }

    /// How many tiles it has.
    pub fn tiles(self) -> usize {
        match self {
            Grid::Two => 4,
            Grid::Three => 9,
            Grid::OnePlusFour => 5,
            Grid::OnePlusEight => 9,
            Grid::TwoPlusEight => 10,
        }
    }

    /// How many of its tiles (the first ones) are large: Program and Preview go there.
    pub fn large(self) -> usize {
        match self {
            Grid::Two | Grid::Three => 0,
            Grid::OnePlusFour | Grid::OnePlusEight => 1,
            Grid::TwoPlusEight => 2,
        }
    }

    /// Each tile's cell in `area`, `gap` apart; `aspect`: a picture's width over its height
    /// (the small tiles keep it).
    pub fn cells(self, area: Rect, gap: f32, aspect: f32) -> Vec<Rect> {
        let Rect { x, y, w, h } = area;
        let grid = |cols: usize, rows: usize, at: Rect| -> Vec<Rect> {
            let cw = (at.w - gap * (cols - 1) as f32) / cols as f32;
            let ch = (at.h - gap * (rows - 1) as f32) / rows as f32;
            (0..rows)
                .flat_map(|r| (0..cols).map(move |c| (r, c)))
                .map(|(r, c)| Rect { x: at.x + c as f32 * (cw + gap), y: at.y + r as f32 * (ch + gap), w: cw, h: ch })
                .collect()
        };
        match self {
            Grid::Two => grid(2, 2, area),
            Grid::Three => grid(3, 3, area),
            Grid::OnePlusFour => {
                // four down the right, each the picture's shape; the large one takes the rest
                let sh = (h - 3.0 * gap) / 4.0;
                let sw = (sh * aspect).min(w * 0.4);
                let mut cells = vec![Rect { x, y, w: w - gap - sw, h }];
                cells.extend(grid(1, 4, Rect { x: x + w - sw, y, w: sw, h }));
                cells
            }
            Grid::OnePlusEight => {
                let sw = (w - 7.0 * gap) / 8.0;
                let sh = (sw / aspect).min(h * 0.4);
                let mut cells = vec![Rect { x, y, w, h: h - gap - sh }];
                cells.extend(grid(8, 1, Rect { x, y: y + h - sh, w, h: sh }));
                cells
            }
            Grid::TwoPlusEight => {
                let sw = (w - 3.0 * gap) / 4.0;
                let sh = (sw / aspect).min((h - 2.0 * gap) / 3.0);
                let below = 2.0 * sh + gap;
                let mut cells = grid(2, 1, Rect { x, y, w, h: h - gap - below });
                cells.extend(grid(4, 2, Rect { x, y: y + h - below, w, h: below }));
                cells
            }
        }
    }
}

/// A rectangle, in pixels of the multiview's picture.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    /// A picture of `aspect` (width over height) fitted whole inside, centred.
    pub fn fit(self, aspect: f32) -> Rect {
        let (w, h) =
            if self.w / self.h.max(1.0) > aspect { (self.h * aspect, self.h) } else { (self.w, self.w / aspect) };
        Rect { x: self.x + (self.w - w) / 2.0, y: self.y + (self.h - h) / 2.0, w, h }
    }

    fn inset(self, d: f32) -> Rect {
        Rect { x: self.x + d, y: self.y + d, w: (self.w - 2.0 * d).max(0.0), h: (self.h - 2.0 * d).max(0.0) }
    }
}

/// What a tile shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shows {
    /// The canvas's program, as it goes out.
    Program,
    /// A scene, whether it's on air or not.
    Scene(Id),
    /// A source alone.
    Source(Id),
    /// Nothing.
    Empty,
}

/// What a tile's frame says about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tally {
    #[default]
    None,
    /// On air (red).
    Program,
    /// Cued next (green).
    Preview,
}

/// A tile: what it shows and what's drawn over it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub shows: Shows,
    pub name: String,
    /// Its number (a scene's place in the list, as its key).
    pub number: Option<u32>,
    pub tally: Tally,
    /// The meters its sound is the loudest of (mixer tracks; the program: the master).
    pub meters: Vec<Id>,
}

/// What's drawn besides the pictures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub tally: bool,
    pub names: bool,
    pub meters: bool,
    /// The bar on top: live time, recording time and the time of day.
    pub clock: bool,
    /// The time of day's offset from UTC, in seconds.
    pub utc_offset_s: i32,
}

/// Everything a multiview shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    /// The canvas the scenes are laid out in, and its size.
    pub canvas: Id,
    pub canvas_size: (u32, u32),
    pub grid: Grid,
    /// Its tiles in order (the large ones first); fewer than the grid has leave the rest empty.
    pub tiles: Vec<Tile>,
    pub options: Options,
}

// ---------------------------------------------------------------- the handle

/// A multiview being drawn. Its picture goes to [`Multiview::preview`]; dropping it stops it.
pub struct Multiview {
    inner: Arc<Inner>,
    out: Preview,
    thread: Option<JoinHandle<()>>,
}

struct Inner {
    state: Mutex<State>,
    bell: Condvar,
}

struct State {
    spec: Spec,
    size: (u32, u32),
    /// The spec or the size changed since the last picture.
    changed: bool,
    /// A tile has a frame newer than the last picture.
    fresh: bool,
    /// Each tile's newest frame, by what it shows.
    frames: HashMap<Shows, Buffer>,
    closed: bool,
}

// SAFETY: the frames are reference-counted pictures that may be held on any thread (CoreVideo
// buffers, Lightair's Windows pictures); everything is behind the mutex.
unsafe impl Send for State {}

impl Multiview {
    /// Starts drawing `spec` at `size` pixels; `None` when there's no GPU or thread.
    pub fn start(spec: Spec, size: (u32, u32)) -> Option<Multiview> {
        if !crate::compose::start() {
            return None;
        }
        let gpu = lightair_render::shared_gpu().map_err(|e| tracing::error!(%e, "multiview: no GPU")).ok()?;
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                spec,
                size: even(size),
                changed: true,
                fresh: false,
                frames: HashMap::new(),
                closed: false,
            }),
            bell: Condvar::new(),
        });
        let out = Preview::attach();
        let (theirs, picture) = (inner.clone(), out.clone());
        let thread = std::thread::Builder::new()
            .name("lightair-multiview".into())
            .spawn(move || run(&theirs, &picture, gpu))
            .map_err(|e| tracing::error!(%e, "multiview: no thread"))
            .ok()?;
        Some(Multiview { inner, out, thread: Some(thread) })
    }

    /// Shows `spec` from the next picture.
    pub fn set(&self, spec: Spec) {
        let mut s = self.inner.state.lock();
        if s.spec != spec {
            s.spec = spec;
            s.changed = true;
            drop(s);
            self.inner.bell.notify_one();
        }
    }

    /// Draws at `size` pixels from the next picture.
    pub fn set_size(&self, size: (u32, u32)) {
        let size = even(size);
        let mut s = self.inner.state.lock();
        if s.size != size {
            s.size = size;
            s.changed = true;
            drop(s);
            self.inner.bell.notify_one();
        }
    }

    /// The preview its pictures go to (give it the window's layer).
    pub fn preview(&self) -> &Preview {
        &self.out
    }
}

impl Drop for Multiview {
    fn drop(&mut self) {
        self.inner.state.lock().closed = true;
        self.inner.bell.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn even(size: (u32, u32)) -> (u32, u32) {
    (size.0.clamp(64, 7680) & !1, size.1.clamp(64, 4320) & !1)
}

// ---------------------------------------------------------------- the thread

/// A tile's preview, and the size it was asked for.
struct Source {
    preview: Preview,
    size: (u32, u32),
}

fn run(inner: &Arc<Inner>, out: &Preview, gpu: SharedGpu) {
    let mut draw = Draw::new(gpu);
    let mut sources: HashMap<Shows, Source> = HashMap::new();
    let mut ring: Option<Ring> = None;
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut meters = Meters::default();
    let mut said = String::new();
    let period = Duration::from_secs_f64(1.0 / FPS as f64);
    loop {
        let (spec, size, frames, changed) = {
            let mut s = inner.state.lock();
            let ticking = s.spec.options.meters || s.spec.options.clock;
            if !s.closed && !s.fresh && !s.changed {
                let wait = if ticking { Duration::from_secs_f64(1.0 / METER_FPS) } else { Duration::from_secs(1) };
                inner.bell.wait_for(&mut s, wait);
            }
            if s.closed {
                return;
            }
            let changed = std::mem::take(&mut s.changed);
            let fresh = std::mem::take(&mut s.fresh);
            // the meters and the clock: drawn again only when they change
            let moved = s.spec.options.meters && meters.read(&s.spec.tiles);
            let text = if s.spec.options.clock { bar_text(s.spec.options.utc_offset_s) } else { String::new() };
            let ticked = text != said;
            if !(changed || fresh || moved || ticked) {
                continue;
            }
            said = text;
            (s.spec.clone(), s.size, s.frames.clone(), changed)
        };
        // never sooner than a frame after the last picture (frames that come meanwhile wait)
        let since = last.elapsed();
        if since < period {
            std::thread::sleep(period - since);
        }
        let layout = Layout::of(&spec, size);
        if changed {
            keep_sources(inner, &mut sources, &spec, &layout);
            // frames of tiles no longer shown go
            let shown: HashSet<Shows> = spec.tiles.iter().map(|t| t.shows).collect();
            inner.state.lock().frames.retain(|k, _| shown.contains(k));
        }
        let ring = match &mut ring {
            Some(r) if r.size == size => r,
            _ => ring.insert(Ring::new(size)),
        };
        last = Instant::now();
        if let Some(i) = ring.free(&draw.gpu.device) {
            let started = Instant::now();
            let ok = draw.picture(&spec, &layout, &frames, &meters, &said, &ring.slots[i].texture);
            stats(started, ok);
            if ok.is_some() {
                ring.handed(i);
                out.push(&ring.slots[i].buffer);
            }
        }
    }
}

/// Makes a preview for each thing the tiles show (and lets go of the others), each at its
/// tile's size.
fn keep_sources(inner: &Arc<Inner>, sources: &mut HashMap<Shows, Source>, spec: &Spec, layout: &Layout) {
    let wanted: HashMap<Shows, (u32, u32)> = spec
        .tiles
        .iter()
        .zip(&layout.tiles)
        .filter(|(t, _)| t.shows != Shows::Empty)
        .map(|(t, cell)| {
            let r = cell.picture;
            (t.shows, ((r.w.round() as u32).max(2) & !1, (r.h.round() as u32).max(2) & !1))
        })
        .collect();
    sources.retain(|k, _| wanted.contains_key(k));
    for (shows, size) in wanted {
        if let Some(s) = sources.get_mut(&shows) {
            if s.size != size {
                s.size = size;
                s.preview.set_size(Some(size));
            }
            continue;
        }
        let preview = match shows {
            Shows::Program => {
                let p = Preview::attach_canvas(spec.canvas);
                if !p.compose_program() {
                    continue;
                }
                p
            }
            Shows::Scene(id) | Shows::Source(id) => {
                let p = Preview::attach();
                p.set_size(Some(size));
                p.set_source(Some((id, spec.canvas)));
                p
            }
            Shows::Empty => continue,
        };
        preview.set_rate(Some(FPS));
        let weak: Weak<Inner> = Arc::downgrade(inner);
        preview.set_tap(Some(Arc::new(move |frame: &Buffer| {
            let Some(inner) = weak.upgrade() else { return };
            let mut s = inner.state.lock();
            s.frames.insert(shows, frame.clone());
            s.fresh = true;
            drop(s);
            inner.bell.notify_one();
        })));
        sources.insert(shows, Source { preview, size });
    }
}

/// The bar's text now: live time, recording time and the time of day (what it draws again when
/// it changes).
fn bar_text(utc_offset_s: i32) -> String {
    let (live, rec) = times();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let day = (now + utc_offset_s as i64).rem_euclid(86_400);
    format!(
        "{}|{}|{:02}:{:02}:{:02}",
        live.unwrap_or_default(),
        rec.unwrap_or_default(),
        day / 3600,
        day / 60 % 60,
        day % 60
    )
}

/// How long the stream has been live and the recording has run, as "01:12:40", if they are.
fn times() -> (Option<String>, Option<String>) {
    use lightair_host::outputs::{OutputState, runtime};
    let hms = |d: Duration| {
        let s = d.as_secs();
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    };
    let rt = runtime();
    let live = rt.any_stream_running().then(|| rt.stream_since().map(|t| hms(t.elapsed()))).flatten();
    let rec = rt.recording();
    let rec = match rec.state {
        OutputState::Active { since } | OutputState::Reconnecting { since } => Some(hms(rec.recorded(since))),
        _ => None,
    };
    (live, rec)
}

// ---------------------------------------------------------------- layout

/// Where everything goes in a picture.
struct Layout {
    /// Pixels per pixel of the design (drawn at 720 high).
    scale: f32,
    size: (f32, f32),
    /// The bar on top, if the clock shows.
    bar: Option<Rect>,
    tiles: Vec<Cell>,
}

struct Cell {
    /// The tile's whole cell.
    at: Rect,
    /// Its picture in it (the canvas's shape, fitted).
    picture: Rect,
    large: bool,
    /// How much larger than the design its labels and meters are drawn.
    k: f32,
}

impl Layout {
    fn of(spec: &Spec, size: (u32, u32)) -> Layout {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let scale = (h / 720.0).clamp(0.5, 4.0);
        let bar = spec.options.clock.then_some(Rect { x: 0.0, y: 0.0, w, h: (30.0 * scale).round() });
        let pad = (4.0 * scale).round();
        let top = bar.map_or(0.0, |b| b.h);
        let area = Rect { x: pad, y: top + pad, w: w - 2.0 * pad, h: h - top - 2.0 * pad };
        let aspect = spec.canvas_size.0.max(1) as f32 / spec.canvas_size.1.max(1) as f32;
        let large = spec.grid.large();
        let tiles = spec
            .grid
            .cells(area, pad, aspect)
            .into_iter()
            .enumerate()
            .map(|(i, at)| {
                let large = i < large;
                // the design's tiles: large ones 320 high, small ones 177
                let k = (at.h / if large { 320.0 } else { 177.0 }).clamp(0.5, 3.0);
                Cell { at, picture: at.fit(aspect), large, k }
            })
            .collect();
        Layout { scale, size: (w, h), bar, tiles }
    }
}

/// Which tile of a multiview `size` big (any unit) is at `at`: for a click on its window.
pub fn tile_at(grid: Grid, clock: bool, canvas_size: (u32, u32), size: (f32, f32), at: (f32, f32)) -> Option<usize> {
    let spec = Spec {
        canvas: Id::nil(),
        canvas_size,
        grid,
        tiles: Vec::new(),
        options: Options { tally: false, names: false, meters: false, clock, utc_offset_s: 0 },
    };
    let layout = Layout::of(&spec, (size.0.max(1.0) as u32, size.1.max(1.0) as u32));
    layout.tiles.iter().position(|c| {
        let r = c.at;
        at.0 >= r.x && at.0 < r.x + r.w && at.1 >= r.y && at.1 < r.y + r.h
    })
}

// ---------------------------------------------------------------- meters

/// Each tile's two bars as shown (dBFS, falling at 24 dB a second), and when they were read.
#[derive(Default)]
struct Meters {
    bars: HashMap<Vec<Id>, [f32; 2]>,
    read: Option<Instant>,
    /// The bars' heights, in 1/64ths of the meter, last drawn.
    drawn: HashMap<Vec<Id>, [u8; 2]>,
}

impl Meters {
    /// Reads the tiles' meters; true when a bar moved enough to be drawn again.
    fn read(&mut self, tiles: &[Tile]) -> bool {
        let now = Instant::now();
        let dt = self.read.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        self.read = Some(now);
        let mut moved = false;
        let wanted: HashSet<&Vec<Id>> = tiles.iter().map(|t| &t.meters).collect();
        self.bars.retain(|k, _| wanted.contains(k));
        self.drawn.retain(|k, _| wanted.contains(k));
        for ids in wanted {
            if ids.is_empty() {
                continue;
            }
            let mut peak = [f32::NEG_INFINITY; 2];
            for id in ids {
                if let Some(cell) = lightair_host::meters::meters().get(*id) {
                    let l = cell.levels();
                    peak[0] = peak[0].max(l.peak[0]);
                    peak[1] = peak[1].max(l.peak[1]);
                }
            }
            let bars = self.bars.entry(ids.clone()).or_insert([f32::NEG_INFINITY; 2]);
            for c in 0..2 {
                // rises at once, falls at 24 dB a second
                let fallen = if bars[c].is_finite() { bars[c] - 24.0 * dt } else { f32::NEG_INFINITY };
                bars[c] = if peak[c] > fallen {
                    peak[c]
                } else if fallen < -90.0 {
                    f32::NEG_INFINITY
                } else {
                    fallen
                };
            }
            let q = |db: f32| (frac(db) * 64.0).round() as u8;
            let now_q = [q(bars[0]), q(bars[1])];
            if self.drawn.get(ids) != Some(&now_q) {
                self.drawn.insert(ids.clone(), now_q);
                moved = true;
            }
        }
        moved
    }

    fn of(&self, ids: &[Id]) -> [f32; 2] {
        self.bars.get(ids).copied().unwrap_or([f32::NEG_INFINITY; 2])
    }
}

/// A level's place up a meter (as the mixer's: −60 dBFS at the bottom, 0 at the top).
fn frac(db: f32) -> f32 {
    if db.is_finite() { ((db + 60.0) / 60.0).clamp(0.0, 1.0) } else { 0.0 }
}

// ---------------------------------------------------------------- drawing

/// The design's colours (sRGB, as drawn).
mod colour {
    pub const RED: u32 = 0xFF3B4A;
    pub const GREEN: u32 = 0x34D399;
    pub const BORDER: u32 = 0x2B2B30;
    pub const TEXT: u32 = 0xF0F0F2;
    pub const DIM: u32 = 0xA9A9B1;
    pub const REC: u32 = 0xFF5A3D;
    pub const DARK: u32 = 0x0E0E0F;
    pub const YELLOW: u32 = 0xFBBF24;
    pub const PEAK: u32 = 0xF87171;
    pub const EMPTY: u32 = 0x14141A;
}

/// `rgb` with `alpha`, premultiplied, 0–1.
fn rgba(rgb: u32, alpha: f32) -> [f32; 4] {
    let c = |s: u32| ((rgb >> s) & 0xFF) as f32 / 255.0 * alpha;
    [c(16), c(8), c(0), alpha]
}

/// A vertex: where (clip space), its texture place, its colour (premultiplied; the texture is
/// multiplied by it), and for a rounded box its place in the box (pixels), the box's size and
/// corner radius.
type Vertex = [f32; 13];

const SHADER: &str = r#"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;

struct V {
    @builtin(position) at: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) colour: vec4<f32>,
    @location(2) local: vec2<f32>,
    @location(3) shape: vec3<f32>,
};

@vertex
fn vs(@location(0) at: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) colour: vec4<f32>,
      @location(3) local: vec2<f32>, @location(4) shape: vec3<f32>) -> V {
    var v: V;
    v.at = vec4<f32>(at, 0.0, 1.0);
    v.uv = uv;
    v.colour = colour;
    v.local = local;
    v.shape = shape;
    return v;
}

@fragment
fn fs(v: V) -> @location(0) vec4<f32> {
    var c = textureSample(picture, linear_sampler, v.uv) * v.colour;
    let r = v.shape.z;
    if (r > 0.0) {
        let half = v.shape.xy * 0.5;
        let q = abs(v.local - half) - (half - vec2<f32>(r));
        let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
        c = c * clamp(0.5 - d, 0.0, 1.0);
    }
    return c;
}
"#;

/// A label drawn into a texture.
struct Text {
    texture: wgpu::Texture,
    size: (u32, u32),
    /// The picture it was last used for.
    used: u64,
}

/// What a label looks like.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Words {
    text: String,
    px: u32,
    bold: bool,
    mono: bool,
}

/// What a quad shows: a tile's picture, a label, or a colour.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Fill {
    Picture(Shows),
    Text(usize),
    Solid,
}

struct Draw {
    gpu: SharedGpu,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::Texture,
    /// The labels drawn, and where each is in `texts` (only added to while a picture is made).
    texts: Vec<Text>,
    words: HashMap<Words, usize>,
    pictures: u64,
}

impl Draw {
    fn new(gpu: SharedGpu) -> Draw {
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("lightair-multiview"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lightair-multiview"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("lightair-multiview"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = [
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 8, shader_location: 1 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: 16, shader_location: 2 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 32, shader_location: 3 },
            wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x3, offset: 40, shader_location: 4 },
        ];
        let buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        })];
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("lightair-multiview"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: Some(wgpu::BlendState { color: over, alpha: over }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lightair-multiview"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = upload(&gpu, &[255, 255, 255, 255], (1, 1));
        Draw { gpu, pipeline, layout, sampler, white, texts: Vec::new(), words: HashMap::new(), pictures: 0 }
    }

    /// Too many labels kept: only those the last picture used stay.
    fn forget_texts(&mut self) {
        if self.texts.len() < TEXTS {
            return;
        }
        let last = self.pictures;
        let mut texts: Vec<Option<Text>> = std::mem::take(&mut self.texts).into_iter().map(Some).collect();
        for (w, i) in std::mem::take(&mut self.words) {
            if let Some(t) = texts[i].take().filter(|t| t.used == last) {
                self.words.insert(w, self.texts.len());
                self.texts.push(t);
            }
        }
    }

    /// A label's texture (drawn the first time): its place in `texts` and its size.
    fn text(&mut self, words: Words) -> Option<(usize, (u32, u32))> {
        let n = self.pictures;
        let i = match self.words.get(&words) {
            Some(i) => *i,
            None => {
                let face = if words.mono { lightair_fonts::bundled::MONO } else { lightair_fonts::bundled::SANS };
                let settings = serde_json::json!({
                    "font": {"face": face, "size": words.px, "flags": if words.bold { 1 } else { 0 }},
                    "align": "left",
                });
                let (rgba, size) = crate::text::draw(&settings, &words.text);
                if size.0 == 0 || size.1 == 0 || rgba.len() < (size.0 * size.1 * 4) as usize {
                    return None;
                }
                let texture = upload(&self.gpu, &rgba, size);
                self.texts.push(Text { texture, size, used: n });
                self.words.insert(words, self.texts.len() - 1);
                self.texts.len() - 1
            }
        };
        let t = &mut self.texts[i];
        t.used = n;
        Some((i, t.size))
    }

    /// Draws a picture of `spec` into `out`, waiting for the GPU; the GPU's time, or `None`
    /// when it didn't finish.
    fn picture(
        &mut self,
        spec: &Spec,
        layout: &Layout,
        frames: &HashMap<Shows, Buffer>,
        meters: &Meters,
        bar: &str,
        out: &wgpu::Texture,
    ) -> Option<Duration> {
        self.forget_texts();
        self.pictures += 1;
        let mut quads = Quads::new(layout.size);
        let s = layout.scale;
        // the bar: LIVE and its time, REC and its time, the time of day on the right
        if let Some(b) = layout.bar {
            let mut parts = bar.split('|');
            let (live, rec, clock) =
                (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let mid = b.y + b.h / 2.0;
            let mut x = b.x + 12.0 * s;
            if !live.is_empty() {
                let label = self.label("LIVE", 10.0 * s, true, false);
                let pill = Rect { x, y: mid - 9.0 * s, w: label.0 + 12.0 * s, h: 18.0 * s };
                quads.solid(pill, rgba(colour::RED, 1.0), 3.0 * s);
                quads.text(label.1, label.2, pill.x + 6.0 * s, mid, rgba(0xFFFFFF, 1.0));
                x = pill.x + pill.w + 8.0 * s;
                let t = self.label(live, 12.0 * s, false, true);
                quads.text(t.1, t.2, x, mid, rgba(colour::TEXT, 1.0));
                x += t.0 + 16.0 * s;
            }
            if !rec.is_empty() {
                let d = 8.0 * s;
                quads.solid(Rect { x, y: mid - d / 2.0, w: d, h: d }, rgba(colour::REC, 1.0), d / 2.0);
                x += d + 5.0 * s;
                let t = self.label(&format!("REC {rec}"), 12.0 * s, false, true);
                quads.text(t.1, t.2, x, mid, rgba(colour::TEXT, 1.0));
            }
            let t = self.label(clock, 12.0 * s, false, true);
            quads.text(t.1, t.2, b.x + b.w - 12.0 * s - t.0, mid, rgba(colour::DIM, 1.0));
        }
        let o = spec.options;
        for (i, cell) in layout.tiles.iter().enumerate() {
            let tile = spec.tiles.get(i).filter(|t| t.shows != Shows::Empty);
            let k = cell.k;
            let Some(tile) = tile else {
                quads.solid(cell.at, rgba(colour::EMPTY, 1.0), 0.0);
                quads.ring(cell.at, k.max(1.0).round(), rgba(colour::BORDER, 1.0));
                continue;
            };
            if frames.contains_key(&tile.shows) {
                quads.picture(tile.shows, cell.picture);
            }
            let r = cell.at;
            // the name along the bottom, over a shade
            if o.names {
                let bar_h = if cell.large { 26.0 } else { 20.0 } * k;
                let shade = Rect { x: r.x, y: r.y + r.h - bar_h, w: r.w, h: bar_h };
                quads.shade(shade, rgba(0, 0.0), rgba(0, 0.75));
                let base = r.y + r.h - 4.0 * k;
                let mut x = r.x + 8.0 * k;
                if let Some(n) = tile.number {
                    let t = self.label(&n.to_string(), 10.0 * k, false, true);
                    quads.text_bottom(t.1, t.2, x, base, rgba(0xFFFFFF, 0.7), None);
                    x += t.0 + 6.0 * k;
                }
                let px = if cell.large { 15.0 } else { 11.0 } * k;
                let room = (r.x + r.w - 8.0 * k - if o.meters { 14.0 * k } else { 0.0 }) - x;
                let t = self.label(&tile.name, px, true, false);
                quads.text_bottom(t.1, t.2, x, base, rgba(0xFFFFFF, 1.0), Some(room));
            }
            // its tag: PROGRAM or PREVIEW, top right
            if o.tally && tile.tally != Tally::None {
                let (word, bg, fg) = match tile.tally {
                    Tally::Program => ("PROGRAM", colour::RED, 0xFFFFFF),
                    _ => ("PREVIEW", colour::GREEN, colour::DARK),
                };
                let t = self.label(word, 10.0 * k, true, false);
                let pill =
                    Rect { x: r.x + r.w - 6.0 * k - t.0 - 12.0 * k, y: r.y + 6.0 * k, w: t.0 + 12.0 * k, h: 16.0 * k };
                quads.solid(pill, rgba(bg, 1.0), 3.0 * k);
                quads.text(t.1, t.2, pill.x + 6.0 * k, pill.y + pill.h / 2.0, rgba(fg, 1.0));
            }
            // its meters, bottom right: two thin bars
            if o.meters && !tile.meters.is_empty() {
                let (bw, bh) = if cell.large { (4.0, 64.0) } else { (3.0, 36.0) };
                let (bw, bh, gap) = (bw * k, (bh * k).min(r.h * 0.6), 2.0 * k);
                let bars = meters.of(&tile.meters);
                for (c, level) in bars.iter().enumerate() {
                    let x = r.x + r.w - 6.0 * k - (2.0 - c as f32) * bw - (1.0 - c as f32) * gap;
                    let track = Rect { x, y: r.y + r.h - 6.0 * k - bh, w: bw, h: bh };
                    quads.solid(track, rgba(0xFFFFFF, 0.12), bw / 2.0);
                    let filled = frac(*level) * bh;
                    // green up to −20 dBFS, yellow to −9, red above
                    for (from, to, c) in [
                        (0.0, frac(-20.0), colour::GREEN),
                        (frac(-20.0), frac(-9.0), colour::YELLOW),
                        (frac(-9.0), 1.0, colour::PEAK),
                    ] {
                        let (a, b) = (from * bh, (to * bh).min(filled));
                        if b > a {
                            quads.solid(Rect { x, y: track.y + bh - b, w: bw, h: b - a }, rgba(c, 1.0), 0.0);
                        }
                    }
                }
            }
            // its frame: red on air, green cued, else a thin line
            match (o.tally, tile.tally) {
                (true, Tally::Program) => {
                    quads.ring(r, if cell.large { 3.0 } else { 2.0 } * k.max(1.0), rgba(colour::RED, 1.0))
                }
                (true, Tally::Preview) => {
                    quads.ring(r, if cell.large { 3.0 } else { 2.0 } * k.max(1.0), rgba(colour::GREEN, 1.0))
                }
                _ => quads.ring(r, k.max(1.0).round(), rgba(colour::BORDER, 1.0)),
            }
        }
        self.submit(quads, frames, out)
    }

    /// A label's texture: (its width in pixels, its index, its size).
    fn label(&mut self, text: &str, px: f32, bold: bool, mono: bool) -> (f32, usize, (u32, u32)) {
        let words = Words { text: text.to_string(), px: px.round().max(6.0) as u32, bold, mono };
        match self.text(words) {
            Some((i, size)) => (size.0 as f32, i, size),
            None => (0.0, usize::MAX, (0, 0)),
        }
    }

    fn submit(&mut self, quads: Quads, frames: &HashMap<Shows, Buffer>, out: &wgpu::Texture) -> Option<Duration> {
        let device = &self.gpu.device;
        // each fill's bind group: the tiles' pictures as textures (held until the GPU is done)
        let view_of = |t: &wgpu::Texture| t.create_view(&Default::default());
        let group = |view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lightair-multiview"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            })
        };
        let texts = &self.texts;
        let mut groups: HashMap<Fill, wgpu::BindGroup> = HashMap::new();
        let mut held: Vec<wgpu::Texture> = Vec::new();
        for (fill, _) in &quads.list {
            if groups.contains_key(fill) {
                continue;
            }
            let texture = match fill {
                Fill::Solid => self.white.clone(),
                Fill::Text(i) => match texts.get(*i) {
                    Some(t) => t.texture.clone(),
                    None => continue,
                },
                Fill::Picture(shows) => match frames.get(shows).and_then(|b| crate::buffer_gpu::sampled(device, b)) {
                    Some(t) => t,
                    None => continue,
                },
            };
            groups.insert(*fill, group(&view_of(&texture)));
            held.push(texture);
        }
        let vertices: Vec<f32> = quads.list.iter().flat_map(|(_, v)| v.iter().flatten().copied()).collect();
        let bytes: &[u8] = bytemuck::cast_slice(&vertices);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lightair-multiview"),
            size: bytes.len().max(16) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !bytes.is_empty() {
            self.gpu.queue.write_buffer(&buffer, 0, bytes);
        }
        let target = view_of(out);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lightair-multiview"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_vertex_buffer(0, buffer.slice(..));
            for (i, (fill, _)) in quads.list.iter().enumerate() {
                let Some(g) = groups.get(fill) else { continue };
                pass.set_bind_group(0, g, &[]);
                let at = i as u32 * 6;
                pass.draw(at..at + 6, 0..1);
            }
        }
        let started = Instant::now();
        let submitted = self.gpu.queue.submit([encoder.finish()]);
        let done =
            device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: Some(GPU_WAIT) }).is_ok();
        drop(held);
        done.then(|| started.elapsed())
    }
}

/// A texture of `rgba` (premultiplied) pixels.
fn upload(gpu: &SharedGpu, rgba: &[u8], (w, h): (u32, u32)) -> wgpu::Texture {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("lightair-multiview-text"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &rgba[..(w * h * 4) as usize],
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    texture
}

/// The quads of a picture, in drawing order, each with what fills it.
struct Quads {
    size: (f32, f32),
    list: Vec<(Fill, [Vertex; 6])>,
}

impl Quads {
    fn new(size: (f32, f32)) -> Quads {
        Quads { size, list: Vec::new() }
    }

    /// `r` filled with `fill` (its texture's `uv` box), coloured `top` to `bottom`, its corners
    /// rounded by `radius`.
    fn quad(&mut self, fill: Fill, r: Rect, uv: [f32; 4], top: [f32; 4], bottom: [f32; 4], radius: f32) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let (w, h) = self.size;
        let corner = |cx: f32, cy: f32| -> Vertex {
            let (px, py) = (r.x + cx * r.w, r.y + cy * r.h);
            let c = if cy > 0.5 { bottom } else { top };
            [
                px / w * 2.0 - 1.0,
                1.0 - py / h * 2.0,
                uv[0] + cx * (uv[2] - uv[0]),
                uv[1] + cy * (uv[3] - uv[1]),
                c[0],
                c[1],
                c[2],
                c[3],
                cx * r.w,
                cy * r.h,
                r.w,
                r.h,
                radius,
            ]
        };
        let (a, b, c, d) = (corner(0.0, 0.0), corner(1.0, 0.0), corner(1.0, 1.0), corner(0.0, 1.0));
        self.list.push((fill, [a, b, c, a, c, d]));
    }

    fn picture(&mut self, shows: Shows, r: Rect) {
        let white = [1.0; 4];
        self.quad(Fill::Picture(shows), r, [0.0, 0.0, 1.0, 1.0], white, white, 0.0);
    }

    fn solid(&mut self, r: Rect, colour: [f32; 4], radius: f32) {
        self.quad(Fill::Solid, r, [0.0, 0.0, 1.0, 1.0], colour, colour, radius);
    }

    fn shade(&mut self, r: Rect, top: [f32; 4], bottom: [f32; 4]) {
        self.quad(Fill::Solid, r, [0.0, 0.0, 1.0, 1.0], top, bottom, 0.0);
    }

    /// A frame `width` thick inside `r`.
    fn ring(&mut self, r: Rect, width: f32, colour: [f32; 4]) {
        let inner = r.inset(width);
        self.solid(Rect { x: r.x, y: r.y, w: r.w, h: width }, colour, 0.0);
        self.solid(Rect { x: r.x, y: r.y + r.h - width, w: r.w, h: width }, colour, 0.0);
        self.solid(Rect { x: r.x, y: inner.y, w: width, h: inner.h }, colour, 0.0);
        self.solid(Rect { x: r.x + r.w - width, y: inner.y, w: width, h: inner.h }, colour, 0.0);
    }

    /// A label (`text`: its index and size) centred on `mid` from `x`.
    fn text(&mut self, text: usize, size: (u32, u32), x: f32, mid: f32, colour: [f32; 4]) {
        if text == usize::MAX {
            return;
        }
        let r = Rect { x: x.round(), y: (mid - size.1 as f32 / 2.0).round(), w: size.0 as f32, h: size.1 as f32 };
        self.quad(Fill::Text(text), r, [0.0, 0.0, 1.0, 1.0], colour, colour, 0.0);
    }

    /// A label with its bottom on `base` from `x`, cut at `room` pixels wide.
    fn text_bottom(&mut self, text: usize, size: (u32, u32), x: f32, base: f32, colour: [f32; 4], room: Option<f32>) {
        if text == usize::MAX {
            return;
        }
        let w = size.0 as f32;
        let shown = room.map_or(w, |r| r.max(0.0).min(w));
        let r = Rect { x: x.round(), y: (base - size.1 as f32).round(), w: shown, h: size.1 as f32 };
        self.quad(Fill::Text(text), r, [0.0, 0.0, shown / w.max(1.0), 1.0], colour, colour, 0.0);
    }
}

// ---------------------------------------------------------------- the stats log

static STATS: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LIGHTAIR_MULTIVIEW_STATS").is_some());

#[derive(Default)]
struct Sums {
    pictures: u32,
    cpu: Duration,
    gpu: Duration,
    failed: u32,
}

static SUMS: LazyLock<Mutex<(Instant, Sums)>> = LazyLock::new(|| Mutex::new((Instant::now(), Sums::default())));

/// A picture begun at `started` drew in `gpu` (`None`: it didn't finish).
fn stats(started: Instant, gpu: Option<Duration>) {
    if !*STATS {
        return;
    }
    let mut g = SUMS.lock();
    let s = &mut g.1;
    match gpu {
        Some(t) => {
            s.pictures += 1;
            s.gpu += t;
            s.cpu += started.elapsed().saturating_sub(t);
        }
        None => s.failed += 1,
    }
    if g.0.elapsed() >= Duration::from_secs(5) {
        let (secs, s) = (g.0.elapsed().as_secs_f64(), &g.1);
        let n = s.pictures.max(1) as f64;
        tracing::info!(
            pictures_per_s = format!("{:.1}", s.pictures as f64 / secs),
            cpu_ms = format!("{:.2}", s.cpu.as_secs_f64() * 1e3 / n),
            gpu_ms = format!("{:.2}", s.gpu.as_secs_f64() * 1e3 / n),
            failed = s.failed,
            "multiview: pictures drawn (mean per picture)"
        );
        *g = (Instant::now(), Sums::default());
    }
}
