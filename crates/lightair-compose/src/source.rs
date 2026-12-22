//! [`CompositionSource`]: compositions' pictures for lightair-render's [`FrameSource`], from
//! Lightair's Chromium. One per app, shared by every renderer.
//!
//! - The Editor's player (`preview`) gets one page per composition, size and values, fastest
//!   settings (layers kept between frames).
//! - An export gets its own pages ([`CompositionSource::set_export_pages`], 2 by default), every
//!   frame on fresh layers, and renders ahead: once two requests show the step between frames,
//!   the next frames are asked for on every page while the exporter draws this one.
//! - Frames are kept on disk ([`FrameCache`], under the data folder): a frame seen before costs a
//!   file read.
//! - A widget from a raw take (`lightair_widgets::take`) is a composition too: its page run again
//!   with what it was handed on air, or, for the ones Lightair's compositor draws itself, drawn
//!   again by the same code from the same data (no page, and nothing worth caching).
//! - Pages not asked for in 30 s close. [`forget`] closes a composition's pages at once (its files
//!   changed); its new hash keys new frames.
//!
//! Threading: `frame()` may be called from any thread except the one that pumps Chromium
//! ([`lightair_web::pump`], the app's main thread), which must keep pumping while it waits.

use crate::cache::{self, FrameCache};
use crate::engine::{Pending, Renderer, Spec, default_epoch};
use lightair_engine::shown::Player;
use lightair_render::sequence::{Media, MediaKind};
use lightair_render::{FrameRequest, FrameSource};
use lightair_widgets::take::{Drawn, Recorded};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// Pages not asked for in this long close.
const IDLE: Duration = Duration::from_secs(30);
/// Seeks queued ahead on each export page.
const AHEAD_PER_PAGE: usize = 3;
/// A recorded widget's frames the player has rendered ahead, and those before a step back (its
/// page only runs forwards: stepping on back finds them in the cache).
const WIDGET_AHEAD: usize = 6;
const WIDGET_BEHIND: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    folder: PathBuf,
    index: String,
    size: (u32, u32),
    values: String,
    export: bool,
}

struct Open {
    renderer: Renderer,
    used: Mutex<Instant>,
    ahead: Mutex<Ahead>,
}

/// An export's frames asked for ahead, by time (µs).
#[derive(Default)]
struct Ahead {
    last: Option<f64>,
    step: Option<f64>,
    pending: BTreeMap<i64, Pending>,
}

struct Inner {
    open: Mutex<HashMap<Key, Arc<Open>>>,
    hashes: Mutex<HashMap<PathBuf, String>>,
    cache: Option<Arc<FrameCache>>,
    epoch_ms: i64,
    export_pages: Mutex<usize>,
    /// The folders looked at: the recorded widget in each, if it's one.
    widgets: Mutex<HashMap<PathBuf, Option<Arc<Widget>>>>,
    /// Recorded widgets drawn natively, open.
    players: Mutex<HashMap<Key, Arc<Mutex<Played>>>>,
}

/// A recorded widget's facts.
struct Widget {
    drawn: Drawn,
    /// Its page's size in CSS pixels, and when its take began.
    view: (u32, u32),
    started_ms: i64,
    /// The rate it was recorded at.
    fps: f64,
}

impl Widget {
    /// The time drawn for the player's `time_s`: the take's own frame nearest it (the player asks
    /// in whole milliseconds; a frame has one time, whichever it asked with).
    fn frame_time(&self, time_s: f64) -> f64 {
        (time_s * self.fps).round() / self.fps
    }
}

struct Played {
    player: Player,
    used: Instant,
}

/// Every source made, for [`forget`].
static SOURCES: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());

/// Compositions' pictures from Lightair's Chromium (see the module's notes).
#[derive(Clone)]
pub struct CompositionSource {
    inner: Arc<Inner>,
}

impl Default for CompositionSource {
    fn default() -> Self {
        Self::new()
    }
}

impl CompositionSource {
    /// A source with its frame cache in the data folder (`Composition frames`, 4 GB at most).
    pub fn new() -> CompositionSource {
        Self::with_cache(Some(FrameCache::default_dir()))
    }

    /// A source with its frame cache in `dir` (`None`: no cache).
    pub fn with_cache(dir: Option<PathBuf>) -> CompositionSource {
        let cache = dir.and_then(|d| match FrameCache::open(d, cache::DEFAULT_LIMIT) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::warn!(%e, "the composition frame cache isn't there: frames aren't kept");
                None
            }
        });
        let inner = Arc::new(Inner {
            open: Mutex::new(HashMap::new()),
            hashes: Mutex::new(HashMap::new()),
            cache,
            epoch_ms: default_epoch(),
            export_pages: Mutex::new(2),
            widgets: Mutex::new(HashMap::new()),
            players: Mutex::new(HashMap::new()),
        });
        let mut all = SOURCES.lock();
        all.retain(|w| w.strong_count() > 0);
        all.push(Arc::downgrade(&inner));
        CompositionSource { inner }
    }

    /// Pages an export renders on at once (2 by default; more helps where the machine has GPU
    /// and cores to spare).
    pub fn set_export_pages(&self, pages: usize) {
        *self.inner.export_pages.lock() = pages.clamp(1, 16);
    }

    /// Where every composition's clock starts (ms since 1970; today's midnight, UTC, by default).
    pub fn epoch_ms(&self) -> i64 {
        self.inner.epoch_ms
    }

    /// Closes every page of compositions in `folder`.
    pub fn forget(&self, folder: &Path) {
        self.inner.forget(folder);
    }

    /// The recorded widget in `folder`, if it's one.
    fn widget(&self, folder: &Path) -> Option<Arc<Widget>> {
        self.inner
            .widgets
            .lock()
            .entry(folder.to_path_buf())
            .or_insert_with(|| {
                Recorded::read(folder).map(|r| {
                    Arc::new(Widget {
                        drawn: r.drawn,
                        view: r.view(),
                        started_ms: r.started_ms,
                        fps: r.fps.0.max(1) as f64 / r.fps.1.max(1) as f64,
                    })
                })
            })
            .clone()
    }

    /// A recorded widget's frame as Lightair's compositor drew it.
    fn drawn_again(&self, req: &FrameRequest<'_>) -> Option<Arc<[u8]>> {
        let folder = &req.media.path;
        let key = Key {
            folder: folder.clone(),
            index: String::new(),
            size: req.size,
            values: serde_json::to_string(req.values).unwrap_or_default(),
            export: !req.preview,
        };
        let played = {
            let mut all = self.inner.players.lock();
            all.retain(|_, p| p.try_lock().is_none_or(|p| p.used.elapsed() < IDLE));
            match all.get(&key) {
                Some(p) => p.clone(),
                None => {
                    let player = Player::open(folder, req.values)
                        .map_err(|e| tracing::warn!(%e, folder = %folder.display(), "a recorded widget didn't open"))
                        .ok()?;
                    let p = Arc::new(Mutex::new(Played { player, used: Instant::now() }));
                    all.insert(key, p.clone());
                    p
                }
            }
        };
        let mut played = played.lock();
        played.used = Instant::now();
        let (rgba, size) = played.player.frame(req.time_s * 1000.0);
        (size == req.size).then_some(rgba)
    }

    /// The moment a composition's clock starts at, for its frames' keys.
    fn clock(&self, folder: &Path) -> i64 {
        self.widget(folder).map_or(self.inner.epoch_ms, |w| w.started_ms)
    }

    /// Whether the frame `req` asks for is in the frame cache (taking it won't render).
    pub fn cached(&self, req: &FrameRequest<'_>) -> bool {
        let m = req.media;
        if self.widget(&m.path).is_some_and(|w| w.drawn == Drawn::Native) {
            return true;
        }
        let Some(c) = &self.inner.cache else { return false };
        let values = serde_json::to_string(req.values).unwrap_or_default();
        let hash = self.hash_of(&m.path, m.composition.as_ref().map(|c| c.hash.as_str()));
        let time_s = self.widget(&m.path).filter(|_| req.preview).map_or(req.time_s, |w| w.frame_time(req.time_s));
        c.contains(&cache::Key::new(&hash, &values, req.size, time_s, self.clock(&m.path)))
    }

    /// How much of a composition's frames are ready in the frame cache, 0 to 1: of the frames at
    /// `times` (its own time, seconds, as the player asks for them), with `values`, at its own
    /// size. Looks at files only (a stat a frame); call it off the window's thread.
    pub fn ready(&self, media: &Media, values: &BTreeMap<String, serde_json::Value>, times: &[f64]) -> f32 {
        if self.widget(&media.path).is_some_and(|w| w.drawn == Drawn::Native) {
            return 1.0;
        }
        let Some(c) = &self.inner.cache else { return 0.0 };
        let clock = self.clock(&media.path);
        if times.is_empty() || media.kind != MediaKind::Composition {
            return 1.0;
        }
        let json = serde_json::to_string(values).unwrap_or_default();
        let hash = self.hash_of(&media.path, media.composition.as_ref().map(|c| c.hash.as_str()));
        let size = if media.width > 0 && media.height > 0 { (media.width, media.height) } else { (1920, 1080) };
        let widget = self.widget(&media.path);
        let at = |t: f64| widget.as_ref().map_or(t, |w| w.frame_time(t));
        let have = times
            .iter()
            .map(|t| at(*t))
            .filter(|&t| c.contains(&cache::Key::new(&hash, &json, size, t, clock)))
            .count();
        have as f32 / times.len() as f32
    }

    fn hash_of(&self, folder: &Path, known: Option<&str>) -> String {
        if let Some(h) = known.filter(|h| !h.is_empty()) {
            return h.to_string();
        }
        if let Some(h) = self.inner.hashes.lock().get(folder) {
            return h.clone();
        }
        let h = lightair_composition::hash(folder).unwrap_or_default();
        self.inner.hashes.lock().insert(folder.to_path_buf(), h.clone());
        h
    }

    fn open(&self, key: &Key, spec: Spec) -> Option<Arc<Open>> {
        let mut open = self.inner.open.lock();
        // pages idle too long close
        open.retain(|_, o| o.used.lock().elapsed() < IDLE);
        if let Some(o) = open.get(key) {
            *o.used.lock() = Instant::now();
            return Some(o.clone());
        }
        let pages = if key.export { *self.inner.export_pages.lock() } else { 1 };
        let renderer = match Renderer::open(&spec, key.size, pages) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(%e, folder = %key.folder.display(), "a composition didn't open");
                return None;
            }
        };
        let o = Arc::new(Open { renderer, used: Mutex::new(Instant::now()), ahead: Mutex::new(Ahead::default()) });
        open.insert(key.clone(), o.clone());
        Some(o)
    }
}

impl Inner {
    fn forget(&self, folder: &Path) {
        self.hashes.lock().remove(folder);
        self.widgets.lock().remove(folder);
        self.players.lock().retain(|k, _| k.folder != folder);
        self.open.lock().retain(|k, _| k.folder != folder);
    }
}

/// Every source's pages of compositions in `folder` close and its hash is read again: its files
/// changed (the next frame loads it anew; frames cached from before no longer match its hash).
pub fn forget(folder: &Path) {
    for s in SOURCES.lock().iter().filter_map(Weak::upgrade) {
        s.forget(folder);
    }
}

fn us(t: f64) -> i64 {
    (t * 1e6).round() as i64
}

impl FrameSource for CompositionSource {
    fn frame(&self, req: &FrameRequest<'_>) -> Option<Arc<[u8]>> {
        let m = req.media;
        if m.kind != MediaKind::Composition || req.size.0 == 0 || req.size.1 == 0 {
            return None;
        }
        let widget = self.widget(&m.path);
        if widget.as_ref().is_some_and(|w| w.drawn == Drawn::Native) {
            return self.drawn_again(req);
        }
        let info = m.composition.as_ref();
        let values = serde_json::to_string(req.values).unwrap_or_default();
        let hash = self.hash_of(&m.path, info.map(|c| c.hash.as_str()));
        let time_s = widget.as_ref().filter(|_| req.preview).map_or(req.time_s, |w| w.frame_time(req.time_s));
        let clock = self.clock(&m.path);
        let key_at = |t: f64| cache::Key::new(&hash, &values, req.size, t, clock);
        let cache_key = key_at(time_s);
        if let Some(c) = &self.inner.cache
            && let Some(rgba) = c.get(&cache_key, req.size)
        {
            return Some(rgba);
        }
        let key = Key {
            folder: m.path.clone(),
            index: info.map_or_else(|| "index.html".to_string(), |c| c.index.clone()),
            size: req.size,
            values: values.clone(),
            export: !req.preview,
        };
        let page_widget = widget.clone();
        let own = if m.width > 0 && m.height > 0 { (m.width, m.height) } else { req.size };
        let mut spec = Spec::new(m.path.clone(), widget.map_or(own, |w| w.view));
        spec.index = key.index.clone();
        spec.fps = info.map_or((30, 1), |c| c.fps);
        spec.values = req.values.clone();
        spec.epoch_ms = self.inner.epoch_ms;
        spec.fresh = key.export;
        let open = self.open(&key, spec)?;
        let r = &open.renderer;
        // stepping back through a recorded widget: the frames before this one too
        let mut before: Vec<(f64, Pending)> = Vec::new();
        if let (Some(w), true, Some(c)) = (&page_widget, req.preview, &self.inner.cache)
            && open.ahead.lock().last.is_some_and(|last| time_s < last && last - time_s < 2.0)
        {
            for k in (1..=WIDGET_BEHIND).rev() {
                let t = w.frame_time(time_s - k as f64 / w.fps);
                if t >= 0.0 && !c.contains(&key_at(t)) {
                    before.push((t, r.request(t)));
                }
            }
        }
        let result = if key.export || page_widget.is_some() {
            let ahead = if key.export { r.pages() * AHEAD_PER_PAGE } else { WIDGET_AHEAD };
            // render ahead on every page, at the step between the last two requests
            let mine = {
                let mut a = open.ahead.lock();
                match a.last {
                    Some(last) if time_s > last && time_s - last < 1.0 => a.step = Some(time_s - last),
                    Some(_) => {
                        a.step = None;
                        a.pending.clear();
                    }
                    None => {}
                }
                a.last = Some(time_s);
                let now = us(time_s);
                // (this one first: a recorded widget's page only runs forwards)
                let mine = a.pending.remove(&now).unwrap_or_else(|| r.request(time_s));
                a.pending.retain(|&k, _| k > now);
                if let Some(step) = a.step {
                    let end = m.duration_ms as f64 / 1000.0 + step;
                    for k in 1..=ahead {
                        let t = time_s + k as f64 * step;
                        let t = page_widget.as_ref().filter(|_| req.preview).map_or(t, |w| w.frame_time(t));
                        if t > end {
                            break;
                        }
                        a.pending.entry(us(t)).or_insert_with(|| r.request(t));
                    }
                }
                mine
            };
            r.take(mine)
        } else {
            r.frame(req.time_s)
        };
        for (t, p) in before {
            if let (Ok(f), Some(c)) = (r.take(p), &self.inner.cache) {
                c.put(key_at(t), req.size, f.rgba);
            }
        }
        match result {
            Ok(f) => {
                if let Some(c) = &self.inner.cache {
                    c.put(cache_key, req.size, f.rgba.clone());
                }
                Some(f.rgba)
            }
            Err(e) => {
                tracing::warn!(%e, folder = %m.path.display(), "a composition frame failed");
                None
            }
        }
    }
}
