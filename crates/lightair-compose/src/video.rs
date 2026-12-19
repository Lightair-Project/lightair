//! Video frames for compositions, by frame index, decoded by Lightair's own reader
//! (lightair-render's media backend), never by the page's player: exact frames, in any order.
//! A few decoders stay open for each file and size, so frames asked for in order (an export,
//! several pages at once) are read on rather than sought.

use lightair_render::media::{self, Decoder, Probe};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Decoders kept for one file at one size.
const KEEP: usize = 4;
/// How far ahead (ms) a decoder reads on rather than opening again.
const READ_ON_MS: u64 = 2_000;

struct Open {
    decoder: Decoder,
    /// The last frame read, its time, and the next one's.
    last: Option<(u64, Vec<u8>)>,
    used: std::time::Instant,
}

type Key = (PathBuf, (u32, u32));

static INFOS: Mutex<Option<HashMap<PathBuf, Probe>>> = Mutex::new(None);
type Decoders = HashMap<Key, Vec<std::sync::Arc<Mutex<Open>>>>;

static OPEN: Mutex<Option<Decoders>> = Mutex::new(None);

/// A video's size, frame rate and length (asked once a file).
pub fn info(path: &Path) -> Result<Probe, String> {
    if let Some(p) = INFOS.lock().get_or_insert_with(HashMap::new).get(path) {
        return Ok(*p);
    }
    let p = media::probe(path).map_err(|e| e.to_string())?;
    INFOS.lock().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), p);
    Ok(p)
}

/// Frame `index` of a video (at its own frame rate), RGBA at `size`; past its end, its last.
pub fn frame(path: &Path, index: u64, size: (u32, u32)) -> Result<Vec<u8>, String> {
    let probe = info(path)?;
    let fps = if probe.fps > 0.0 { probe.fps } else { 30.0 };
    // a frame starts at index / fps: in whole ms, the first ms inside it
    let mut want = ((index as f64) * 1000.0 / fps).ceil() as u64;
    if probe.duration_ms > 0 {
        want = want.min(probe.duration_ms.saturating_sub(1));
    }
    let key = (path.to_path_buf(), size);
    // the decoder nearest before the frame (reads on), else a new one
    let slot = {
        let mut open = OPEN.lock();
        let list = open.get_or_insert_with(HashMap::new).entry(key).or_default();
        let best = list
            .iter()
            .filter_map(|o| {
                let g = o.try_lock()?;
                let at = g.last.as_ref().map_or(g.decoder.next_ms(), |(t, _)| *t);
                (at <= want && want < at + READ_ON_MS).then(|| (want - at, o.clone()))
            })
            .min_by_key(|(d, _)| *d)
            .map(|(_, o)| o);
        match best {
            Some(o) => o,
            None => {
                let decoder = Decoder::open(path, want, fps, size).map_err(|e| e.to_string())?;
                let o = std::sync::Arc::new(Mutex::new(Open { decoder, last: None, used: std::time::Instant::now() }));
                if list.len() >= KEEP
                    && let Some(i) = (0..list.len()).min_by_key(|&i| list[i].try_lock().map(|g| g.used))
                {
                    list.remove(i);
                }
                list.push(o.clone());
                o
            }
        }
    };
    let mut o = slot.lock();
    o.used = std::time::Instant::now();
    loop {
        let next = o.decoder.next_ms();
        if let Some((t, buf)) = &o.last
            && *t <= want
            && (want < next || next <= *t)
        {
            return Ok(buf.clone());
        }
        let mut buf = Vec::new();
        if !o.decoder.next(&mut buf) {
            // the end: the last frame read
            return o
                .last
                .as_ref()
                .map(|(_, b)| b.clone())
                .ok_or_else(|| format!("no frame {index} in {}", path.display()));
        }
        o.last = Some((next, buf));
    }
}
