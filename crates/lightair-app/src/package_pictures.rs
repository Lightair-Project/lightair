//! Pictures for the Packages panel (plans/packages-panel.md): a catalog listing's screenshots,
//! downloaded once and kept as PNG, and each installed widget's own preview: its page drawn
//! off-screen with its placeholder on (samples of what it shows), cropped to what it draws and
//! kept per package version. Nothing here blocks the UI thread: downloads run on one worker
//! thread, and previews are drawn one at a time, stepped by the panel ([`pump`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::{App, Entity};
use lightair_packages::{Installed, PackageId};
use semver::Version;

use crate::studio::Studio;

/// The largest picture downloaded from a catalog.
const DOWNLOAD_LIMIT: u64 = 4 << 20;
/// Pictures are kept at most this wide or tall.
const KEEP: u32 = 960;
/// A widget preview is kept at most this wide or tall.
const KEEP_WIDGET: u32 = 520;
/// How long a widget's page draws before its preview is taken (its entrance played).
const SETTLE: Duration = Duration::from_millis(3200);
/// A page that hasn't drawn by then gives up.
const GIVE_UP: Duration = Duration::from_secs(12);

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// Changes whenever a new picture is ready.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

fn bump() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Known<K> = Mutex<Option<(u64, HashMap<K, Option<PathBuf>>)>>;

/// An answer kept in `known` until a picture is ready (the panel asks as it draws, and looking on
/// disk for each card is slow), else `ask`ed.
fn remembered<K: std::hash::Hash + Eq + Clone>(known: &Known<K>, key: &K, now: u64, ask: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    if let Some((g, map)) = lock(known).as_ref()
        && *g == now
        && let Some(answer) = map.get(key)
    {
        return answer.clone();
    }
    let answer = ask();
    let mut known = lock(known);
    if known.as_ref().is_none_or(|(g, _)| *g != now) {
        *known = Some((now, HashMap::new()));
    }
    if let Some((_, map)) = known.as_mut() {
        map.insert(key.clone(), answer.clone());
    }
    answer
}

fn root() -> PathBuf {
    lightair_platform::paths::data_dir().join("cache").join("package-pictures")
}

fn short_hash(text: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Writes beside the destination, then renames, so a half-written file is never shown.
fn save_png(image: &image::RgbaImage, path: &Path) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let part = path.with_extension("part");
    image.save_with_format(&part, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

fn fit(image: image::RgbaImage, most: u32) -> image::RgbaImage {
    if image.width() <= most && image.height() <= most {
        return image;
    }
    let s = most as f32 / image.width().max(image.height()) as f32;
    let (w, h) =
        (((image.width() as f32 * s).round() as u32).max(1), ((image.height() as f32 * s).round() as u32).max(1));
    image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle)
}

// ------------------------------------------------------------ catalog pictures

static PENDING: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static FAILED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static WORKER: OnceLock<Mutex<mpsc::Sender<String>>> = OnceLock::new();

fn catalog_path(url: &str) -> PathBuf {
    root().join("catalog").join(format!("{}.png", short_hash(url)))
}

/// A catalog picture (an `https://` or `file://` address) on this computer, or `None` while it's
/// fetched (the panel draws again when it's ready: [`generation`]) or when it can't be.
pub fn catalog_picture(url: &str) -> Option<PathBuf> {
    static KNOWN: Known<String> = Mutex::new(None);
    if url.trim().is_empty() {
        return None;
    }
    remembered(&KNOWN, &url.to_string(), generation(), || find_catalog_picture(url))
}

fn find_catalog_picture(url: &str) -> Option<PathBuf> {
    let path = catalog_path(url);
    if path.is_file() {
        return Some(path);
    }
    if lock(&FAILED).get_or_insert_with(HashSet::new).contains(url) {
        return None;
    }
    if !lock(&PENDING).get_or_insert_with(HashSet::new).insert(url.to_string()) {
        return None;
    }
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<String>();
        let _ = std::thread::Builder::new().name("package pictures".into()).spawn(move || {
            let agent = lightair_live::net::agent();
            for url in rx {
                let result = fetch(&agent, &url).and_then(|image| save_png(&fit(image, KEEP), &catalog_path(&url)));
                if let Err(e) = result {
                    tracing::warn!(url, "package picture: {e}");
                    lock(&FAILED).get_or_insert_with(HashSet::new).insert(url.clone());
                }
                lock(&PENDING).get_or_insert_with(HashSet::new).remove(&url);
                bump();
            }
        });
        Mutex::new(tx)
    });
    let _ = lock(worker).send(url.to_string());
    None
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<image::RgbaImage, String> {
    let bytes = match url.strip_prefix("file://") {
        Some(path) => std::fs::read(path).map_err(|e| e.to_string())?,
        None => {
            let mut res = agent.get(url).call().map_err(|e| e.to_string())?;
            res.body_mut().with_config().limit(DOWNLOAD_LIMIT).read_to_vec().map_err(|e| e.to_string())?
        }
    };
    Ok(image::load_from_memory(&bytes).map_err(|e| e.to_string())?.to_rgba8())
}

// ------------------------------------------------------------ widget previews

/// A widget preview to draw: where it's kept, the widget's folder and its package.
struct Wanted {
    dest: PathBuf,
    dir: PathBuf,
    id: PackageId,
    version: Version,
}

/// The newest frame a preview page drew, and when its first came.
#[derive(Default)]
struct Painted {
    frame: Option<(Vec<u8>, u32, u32)>,
    first: Option<Instant>,
}

struct Drawing {
    dest: PathBuf,
    instance: String,
    _page: lightair_web::Page,
    painted: Arc<Mutex<Painted>>,
    opened: Instant,
}

static QUEUE: Mutex<VecDeque<Wanted>> = Mutex::new(VecDeque::new());
static QUEUED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
static DRAWING: Mutex<Option<Drawing>> = Mutex::new(None);
/// The widget server's instances for the page being drawn (the studio adds them to the show's).
static INSTANCES: Mutex<Vec<lightair_widgets::Instance>> = Mutex::new(Vec::new());
/// A preview read and ready to draw: what was wanted, its page and its size.
type Ready = (Wanted, lightair_widgets::Instance, (u32, u32));
/// The next preview's page and size, read from its folder on a thread of its own.
static READY: Mutex<Option<Ready>> = Mutex::new(None);
static READING: AtomicBool = AtomicBool::new(false);

fn widget_path(id: &PackageId, version: &Version, dir: &Path) -> PathBuf {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    root().join("widgets").join(id.as_str()).join(version.to_string()).join(format!("{name}.png"))
}

/// A widget's preview on this computer, or `None` until it's drawn (asked for here; the panel
/// draws again when it's ready) or when it draws nothing.
pub fn widget_picture(id: &PackageId, version: &Version, dir: &Path) -> Option<PathBuf> {
    static KNOWN: Known<PathBuf> = Mutex::new(None);
    let dest = widget_path(id, version, dir);
    remembered(&KNOWN, &dest.clone(), generation(), || find_widget_picture(dest, id, version, dir))
}

fn find_widget_picture(dest: PathBuf, id: &PackageId, version: &Version, dir: &Path) -> Option<PathBuf> {
    if dest.is_file() {
        return Some(dest);
    }
    // drawn before and showed nothing (its placeholder is empty): not drawn again
    if dest.with_extension("none").is_file() {
        return None;
    }
    let mut queued = lock(&QUEUED);
    if queued.get_or_insert_with(HashSet::new).insert(dest.clone()) {
        lock(&QUEUE).push_back(Wanted { dest, dir: dir.to_path_buf(), id: id.clone(), version: version.clone() });
    }
    None
}

/// The pages being drawn for previews, for the widget server (beside the show's widgets).
pub fn preview_instances() -> Vec<lightair_widgets::Instance> {
    lock(&INSTANCES).clone()
}

/// Steps the previews: takes the one being drawn once it has settled, or starts the next. Called
/// a few times a second by the Packages panel while it's open.
pub fn pump(studio: &Entity<Studio>, cx: &mut App) {
    if lock(&QUEUE).is_empty() && lock(&DRAWING).is_none() && lock(&READY).is_none() && !READING.load(Ordering::Acquire) {
        return;
    }
    if !lightair_web::available() {
        tracing::debug!("widget previews: no web engine here");
        return;
    }
    let Some(widgets) = studio.read(cx).widgets.clone() else {
        tracing::debug!("widget previews: no widget server");
        return;
    };
    let mut drawing = lock(&DRAWING);
    if let Some(d) = drawing.as_ref() {
        let painted = lock(&d.painted);
        let settled = painted.first.is_some_and(|t| t.elapsed() >= SETTLE);
        let late = d.opened.elapsed() >= GIVE_UP;
        if !settled && !late {
            return;
        }
        let frame = painted.frame.clone();
        drop(painted);
        let Some(done) = drawing.take() else { return };
        lock(&INSTANCES).retain(|i| i.id != done.instance);
        drop(drawing);
        studio.read(cx).sync_chat();
        let dest = done.dest.clone();
        drop(done);
        match frame {
            Some((bgra, w, h)) => {
                let _ = std::thread::Builder::new().name("widget preview".into()).spawn(move || {
                    match preview_image(&bgra, w, h) {
                        Some(image) => {
                            if let Err(e) = save_png(&image, &dest) {
                                tracing::warn!(path = %dest.display(), "widget preview: {e}");
                            }
                        }
                        None => {
                            tracing::info!(path = %dest.display(), "widget preview: it draws nothing");
                            if let Some(dir) = dest.parent() {
                                let _ = std::fs::create_dir_all(dir);
                            }
                            let _ = std::fs::write(dest.with_extension("none"), b"");
                        }
                    }
                    bump();
                });
            }
            None => {
                tracing::info!(path = %dest.display(), "widget preview: its page didn't draw");
                bump();
            }
        }
        return;
    }
    let ready = lock(&READY).take();
    let Some((next, instance, (w, h))) = ready else {
        // the next one's files are read off the UI thread; it opens on a later step
        if !READING.swap(true, Ordering::AcqRel) {
            match lock(&QUEUE).pop_front() {
                Some(next) => {
                    let spawned = std::thread::Builder::new().name("widget preview".into()).spawn(move || {
                        match lightair_widgets::from_package(&next.dir) {
                            Ok(instance) => {
                                let size = crate::packages::widget_size(&next.dir).unwrap_or((800, 600));
                                *lock(&READY) = Some((next, instance, size));
                            }
                            Err(e) => tracing::warn!(dir = %next.dir.display(), "widget preview: {e}"),
                        }
                        READING.store(false, Ordering::Release);
                    });
                    if spawned.is_err() {
                        READING.store(false, Ordering::Release);
                    }
                }
                None => READING.store(false, Ordering::Release),
            }
        }
        return;
    };
    let (w, h) = (w.clamp(16, 1920), h.clamp(16, 1920));
    lock(&INSTANCES).push(instance.clone());
    studio.read(cx).sync_chat();
    widgets.set_placeholder(&instance.id, true);
    let painted = Arc::new(Mutex::new(Painted::default()));
    let sink_painted = painted.clone();
    let sink: lightair_web::FrameSink = Arc::new(move |bgra: &[u8], fw: u32, fh: u32| {
        let mut p = lock(&sink_painted);
        p.first.get_or_insert_with(Instant::now);
        p.frame = Some((bgra.to_vec(), fw, fh));
    });
    let audio: lightair_web::AudioSink = Arc::new(|_: &[&[f32]], _: u32| {});
    let options = lightair_web::PageOptions {
        url: widgets.url(&instance.id, &instance.key),
        width: w,
        height: h,
        fps: 15,
        zoom: 1.0,
        css: String::new(),
        allow: Some(lightair_web::PageAllow {
            owner: next.id.to_string(),
            hosts: crate::packages::hosts_of(&next.id, &next.version),
        }),
    };
    tracing::info!(widget = %next.dir.display(), "drawing a widget preview");
    let page = lightair_web::Page::open(options, sink, audio);
    page.set_visible(true);
    *drawing = Some(Drawing { dest: next.dest, instance: instance.id, _page: page, painted, opened: Instant::now() });
}

/// A page's frame (premultiplied BGRA) as a picture of what it draws: straight RGBA, cropped to
/// its visible part with a little room, at most [`KEEP_WIDGET`] across. `None` when it draws
/// nothing.
fn preview_image(bgra: &[u8], w: u32, h: u32) -> Option<image::RgbaImage> {
    if bgra.len() < (w * h * 4) as usize {
        return None;
    }
    let mut rgba = image::RgbaImage::new(w, h);
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (i, px) in rgba.pixels_mut().enumerate() {
        let s = &bgra[i * 4..i * 4 + 4];
        let a = s[3];
        let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
        *px = image::Rgba([un(s[2]), un(s[1]), un(s[0]), a]);
        if a > 8 {
            let (x, y) = (i as u32 % w, i as u32 / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if x1 < x0 || y1 < y0 {
        return None;
    }
    let pad = 12;
    let (x0, y0) = (x0.saturating_sub(pad), y0.saturating_sub(pad));
    let (x1, y1) = ((x1 + pad).min(w - 1), (y1 + pad).min(h - 1));
    let cropped = image::imageops::crop_imm(&rgba, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();
    Some(fit(cropped, KEEP_WIDGET))
}

// ------------------------------------------------------------ covers

/// A package's catalog listing, from whichever catalog lists it (Lightair's first).
pub fn listing_of(id: &str) -> Option<crate::catalogs::Offer> {
    crate::catalogs::offers_shared().iter().find(|o| o.id == id).cloned()
}

/// An installed package's cover: its catalog listing's first picture, else its first widget's
/// preview. `None` while neither is ready (or it has neither). Kept until a catalog, the
/// installed packages or a picture change.
pub fn cover(installed: &Installed) -> Option<PathBuf> {
    /// Each package folder's cover, and the generations (catalogs, installed packages, pictures)
    /// they're for.
    type Covers = Option<((u64, u64, u64), HashMap<PathBuf, Option<PathBuf>>)>;
    static KNOWN: Mutex<Covers> = Mutex::new(None);
    let now = (crate::catalogs::generation(), crate::packages::generation(), generation());
    if let Some((g, map)) = lock(&KNOWN).as_ref()
        && *g == now
        && let Some(answer) = map.get(&installed.path)
    {
        return answer.clone();
    }
    let answer = find_cover(installed);
    let mut known = lock(&KNOWN);
    if known.as_ref().is_none_or(|(g, _)| *g != now) {
        *known = Some((now, HashMap::new()));
    }
    if let Some((_, map)) = known.as_mut() {
        map.insert(installed.path.clone(), answer.clone());
    }
    answer
}

fn find_cover(installed: &Installed) -> Option<PathBuf> {
    if let Some(url) = listing_of(installed.id().as_str()).and_then(|o| o.listing.previews.first().cloned())
        && let Some(path) = catalog_picture(&url)
    {
        return Some(path);
    }
    crate::packages::items(installed).into_iter().find_map(|item| match item.how {
        crate::packages::Use::Widget(dir) => widget_picture(installed.id(), installed.version(), &dir),
        _ => None,
    })
}
