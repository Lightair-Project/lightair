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
//! - Pages not asked for in 30 s close. [`forget`] closes a composition's pages at once (its files
//!   changed); its new hash keys new frames.
//!
//! Threading: `frame()` may be called from any thread except the one that pumps Chromium
//! ([`lightair_web::pump`], the app's main thread), which must keep pumping while it waits.

use crate::cache::{self, FrameCache};
use crate::engine::{Pending, Renderer, Spec, default_epoch};
use lightair_render::sequence::{Media, MediaKind};
use lightair_render::{FrameRequest, FrameSource};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// Pages not asked for in this long close.
const IDLE: Duration = Duration::from_secs(30);
/// Seeks queued ahead on each export page.
const AHEAD_PER_PAGE: usize = 3;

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

    /// Whether the frame `req` asks for is in the frame cache (taking it won't render).
    pub fn cached(&self, req: &FrameRequest<'_>) -> bool {
        let Some(c) = &self.inner.cache else { return false };
        let m = req.media;
        let values = serde_json::to_string(req.values).unwrap_or_default();
        let hash = self.hash_of(&m.path, m.composition.as_ref().map(|c| c.hash.as_str()));
        c.contains(&cache::Key::new(&hash, &values, req.size, req.time_s, self.inner.epoch_ms))
    }

    /// How much of a composition's frames are ready in the frame cache, 0 to 1: of the frames at
    /// `times` (its own time, seconds, as the player asks for them), with `values`, at its own
    /// size. Looks at files only (a stat a frame); call it off the window's thread.
    pub fn ready(&self, media: &Media, values: &BTreeMap<String, serde_json::Value>, times: &[f64]) -> f32 {
        let Some(c) = &self.inner.cache else { return 0.0 };
        if times.is_empty() || media.kind != MediaKind::Composition {
            return 1.0;
        }
        let json = serde_json::to_string(values).unwrap_or_default();
        let hash = self.hash_of(&media.path, media.composition.as_ref().map(|c| c.hash.as_str()));
        let size = if media.width > 0 && media.height > 0 { (media.width, media.height) } else { (1920, 1080) };
        let have =
            times.iter().filter(|&&t| c.contains(&cache::Key::new(&hash, &json, size, t, self.inner.epoch_ms))).count();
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
        let info = m.composition.as_ref();
        let values = serde_json::to_string(req.values).unwrap_or_default();
        let hash = self.hash_of(&m.path, info.map(|c| c.hash.as_str()));
        let cache_key = cache::Key::new(&hash, &values, req.size, req.time_s, self.inner.epoch_ms);
        if let Some(c) = &self.inner.cache
            && let Some(rgba) = c.get(&cache_key, req.size)
        {
            return Some(rgba);
        }
        let key = Key {
            folder: m.path.clone(),
            index: info.map_or_else(|| "index.html".to_string(), |c| c.index.clone()),
            size: req.size,
            values,
            export: !req.preview,
        };
        let mut spec =
            Spec::new(m.path.clone(), if m.width > 0 && m.height > 0 { (m.width, m.height) } else { req.size });
        spec.index = key.index.clone();
        spec.fps = info.map_or((30, 1), |c| c.fps);
        spec.values = req.values.clone();
        spec.epoch_ms = self.inner.epoch_ms;
        spec.fresh = key.export;
        let open = self.open(&key, spec)?;
        let r = &open.renderer;
        let result = if key.export {
            // render ahead on every page, at the step between the last two requests
            let mine = {
                let mut a = open.ahead.lock();
                match a.last {
                    Some(last) if req.time_s > last && req.time_s - last < 1.0 => a.step = Some(req.time_s - last),
                    Some(_) => {
                        a.step = None;
                        a.pending.clear();
                    }
                    None => {}
                }
                a.last = Some(req.time_s);
                let now = us(req.time_s);
                let mine = a.pending.remove(&now);
                a.pending.retain(|&k, _| k > now);
                if let Some(step) = a.step {
                    let end = m.duration_ms as f64 / 1000.0 + step;
                    for k in 1..=(r.pages() * AHEAD_PER_PAGE) {
                        let t = req.time_s + k as f64 * step;
                        if t > end {
                            break;
                        }
                        a.pending.entry(us(t)).or_insert_with(|| r.request(t));
                    }
                }
                mine
            };
            r.take(mine.unwrap_or_else(|| r.request(req.time_s)))
        } else {
            r.frame(req.time_s)
        };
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
