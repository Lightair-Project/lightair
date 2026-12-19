//! Frames rendered before, kept on disk under the data folder: keyed by the composition's hash,
//! its values, the size and the time, so scrubbing over a frame already seen costs nothing and an
//! export reuses the preview's. Compressed (fast deflate), written off the caller's thread, and
//! the least recently used go once the folder passes its limit.

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The default limit: 4 GB.
pub const DEFAULT_LIMIT: u64 = 4 << 30;

/// A cached frame's file: this, its width and height, then its pixels each less the one before
/// (bytes, 4 apart: what deflate packs well), deflated, or as they are when that's no smaller
/// ([`RAW`]).
const MAGIC: &[u8; 4] = b"LCF2";
const RAW: &[u8; 4] = b"LCR2";

/// A frame's key: what makes its picture.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    /// The key of the frame at `time_s` of a composition with `hash` (its files), filled with
    /// `values` (canonical JSON: keys sorted), drawn at `size`, with the epoch its clock starts at.
    pub fn new(hash: &str, values: &str, size: (u32, u32), time_s: f64, epoch_ms: i64) -> Key {
        let mut h = Sha256::new();
        h.update(hash.as_bytes());
        h.update([0]);
        h.update(values.as_bytes());
        h.update([0]);
        h.update(size.0.to_le_bytes());
        h.update(size.1.to_le_bytes());
        h.update(((time_s * 1e6).round() as i64).to_le_bytes());
        h.update(epoch_ms.to_le_bytes());
        Key(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// A frame on its way to the cache's thread.
type Pending = (Key, (u32, u32), Arc<[u8]>);

pub struct FrameCache {
    dir: PathBuf,
    limit: u64,
    size: AtomicU64,
    writer: Mutex<Option<crossbeam_channel::Sender<Pending>>>,
}

impl FrameCache {
    /// The cache in `dir` (made when missing), at most `limit` bytes.
    pub fn open(dir: PathBuf, limit: u64) -> std::io::Result<Arc<FrameCache>> {
        std::fs::create_dir_all(&dir)?;
        let size = files(&dir).iter().map(|(_, len, _)| len).sum();
        let cache = Arc::new(FrameCache { dir, limit, size: AtomicU64::new(size), writer: Mutex::new(None) });
        let (tx, rx) = crossbeam_channel::bounded::<Pending>(16);
        let weak = Arc::downgrade(&cache);
        std::thread::Builder::new().name("compose-cache".into()).spawn(move || {
            for (key, size, rgba) in rx {
                let Some(c) = weak.upgrade() else { return };
                if let Err(e) = c.write(&key, size, &rgba) {
                    tracing::debug!(%e, "a composition frame wasn't cached");
                }
            }
        })?;
        *cache.writer.lock() = Some(tx);
        Ok(cache)
    }

    /// The default cache: `<data folder>/Composition frames`.
    pub fn default_dir() -> PathBuf {
        lightair_platform::paths::data_dir().join("Composition frames")
    }

    fn path(&self, key: &Key) -> PathBuf {
        self.dir.join(&key.0[..2]).join(format!("{}.frame", key.0))
    }

    /// A frame kept before: RGBA at `size`, or `None`.
    pub fn get(&self, key: &Key, size: (u32, u32)) -> Option<Arc<[u8]>> {
        let path = self.path(key);
        let mut f = std::fs::File::open(&path).ok()?;
        let mut head = [0u8; 12];
        f.read_exact(&mut head).ok()?;
        let raw = &head[..4] == RAW;
        if (&head[..4] != MAGIC && !raw)
            || u32::from_le_bytes(head[4..8].try_into().ok()?) != size.0
            || u32::from_le_bytes(head[8..12].try_into().ok()?) != size.1
        {
            return None;
        }
        let mut packed = Vec::new();
        f.read_to_end(&mut packed).ok()?;
        let rgba = if raw { packed } else { unfilter(fdeflate::decompress_to_vec(&packed).ok()?) };
        if rgba.len() != size.0 as usize * size.1 as usize * 4 {
            return None;
        }
        // used now: last to go
        let _ = f.set_modified(std::time::SystemTime::now());
        Some(rgba.into())
    }

    /// Whether a frame is kept (a file there; it isn't read).
    pub fn contains(&self, key: &Key) -> bool {
        self.path(key).is_file()
    }

    /// Keeps a frame (written on the cache's own thread; dropped when it's behind).
    pub fn put(&self, key: Key, size: (u32, u32), rgba: Arc<[u8]>) {
        if let Some(tx) = self.writer.lock().as_ref() {
            let _ = tx.try_send((key, size, rgba));
        }
    }

    fn write(&self, key: &Key, size: (u32, u32), rgba: &[u8]) -> std::io::Result<()> {
        let path = self.path(key);
        if path.exists() {
            return Ok(());
        }
        std::fs::create_dir_all(path.parent().unwrap_or(&self.dir))?;
        let packed = fdeflate::compress_to_vec(&filter(rgba));
        let (magic, packed) = if packed.len() < rgba.len() { (MAGIC, packed) } else { (RAW, rgba.to_vec()) };
        let temp = path.with_extension(format!("part{}", std::process::id()));
        {
            let mut f = std::fs::File::create(&temp)?;
            f.write_all(magic)?;
            f.write_all(&size.0.to_le_bytes())?;
            f.write_all(&size.1.to_le_bytes())?;
            f.write_all(&packed)?;
        }
        std::fs::rename(&temp, &path)?;
        let total = self.size.fetch_add(packed.len() as u64 + 12, Ordering::Relaxed) + packed.len() as u64 + 12;
        if total > self.limit {
            self.evict();
        }
        Ok(())
    }

    /// Removes the least recently used frames down to 90% of the limit.
    fn evict(&self) {
        let mut all = files(&self.dir);
        all.sort_by_key(|(_, _, used)| *used);
        let mut total: u64 = all.iter().map(|(_, len, _)| len).sum();
        let target = self.limit / 10 * 9;
        for (path, len, _) in all {
            if total <= target {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= len;
            }
        }
        self.size.store(total, Ordering::Relaxed);
    }
}

/// Each byte less the one 4 before (the same channel of the pixel before).
fn filter(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for i in 4..out.len() {
        out[i] = rgba[i].wrapping_sub(rgba[i - 4]);
    }
    out
}

fn unfilter(mut v: Vec<u8>) -> Vec<u8> {
    for i in 4..v.len() {
        v[i] = v[i].wrapping_add(v[i - 4]);
    }
    v
}

/// Every cached frame: path, length, last used.
fn files(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut out = Vec::new();
    for sub in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(sub.path()).into_iter().flatten().flatten() {
            if let Ok(m) = f.metadata()
                && m.is_file()
            {
                out.push((f.path(), m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)));
            }
        }
    }
    out
}
