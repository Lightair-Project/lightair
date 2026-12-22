//! What a raw take keeps of its screens as they were shown (`views.bin`, `lightair_store::views`;
//! docs/plans/raw-takes-as-live.md, 1c): each frame of the program the compositor hands over, with
//! what it drew beyond the document (each screen's zoom and pointer, the cameras shrinking) and
//! which captured pictures were in it.
//!
//! The take's files put every picture on the clock's own frame grid ([`crate::own_outputs`]), the one
//! recorded with the program too: a frame here has the time a recording of the program gives it,
//! so the Editor shows each picture with the zoom, the pointer and the other sources' pictures it
//! was on air with. Frames wait a moment before they're written, until the captured pictures in
//! them have their places on the grid.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use lightair_model::Id;
use lightair_store::views::{Frame, Pointer, PointerPicture, Screen, Shrunk};
use parking_lot::Mutex;

use crate::show::Drawn;

/// A frame waits at least this long (ns), until its pictures have their places and so do the ones just
/// after it (a busy encoder gives them late); a source with no new picture isn't waited for longer
/// than this, and nothing longer than that.
const WAIT_NS: i64 = 250_000_000;
const IDLE_NS: i64 = 1_500_000_000;
const LONGEST_NS: i64 = 5_000_000_000;
/// How far past a frame a source's file has to have got (ns).
const PAST_NS: i64 = 100_000_000;
/// Every file without a picture for longer than this (ns) is a stall.
const STALL_NS: i64 = 200_000_000;
/// Stalls are looked for once everything had this long (ns) to come back.
const SETTLED_NS: i64 = 2_000_000_000;
/// The most frames and places kept, should nobody take them (a few seconds').
const MOST: usize = 1_000;
/// The most pictures of the system's pointer one take keeps.
const MOST_PICTURES: usize = 64;

/// A frame of the program as handed over: when, and what it drew.
struct Handed {
    at_ns: i64,
    drawn: Arc<Drawn>,
}

/// The canvas whose frames are kept, while a take records.
static CANVAS: Mutex<Option<Id>> = Mutex::new(None);
static FRAMES: Mutex<VecDeque<Handed>> = Mutex::new(VecDeque::new());
/// Where the captured pictures a take records went on the grid: by source, when each was captured and
/// its time in the files (the program clock's, ns).
static PLACED: Mutex<Option<Placed>> = Mutex::new(None);
type Placed = HashMap<Id, VecDeque<(i64, i64)>>;

/// When each source's pictures came from their captures (the program clock's, ns).
static ARRIVED: Mutex<Option<HashMap<Id, VecDeque<i64>>>> = Mutex::new(None);
/// When the program's newest frame was handed over.
static HANDED: Mutex<Option<i64>> = Mutex::new(None);
/// Stretches a file (or the program: `None`) went without a picture, not looked at yet.
static GAPS: Mutex<Vec<Gap>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
struct Gap {
    of: Option<Id>,
    from: i64,
    to: i64,
}

/// A moment every file of a take missed pictures at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stall {
    /// When it began (the program clock's, ns), and how long it was.
    pub at_ns: i64,
    pub len_ns: i64,
    /// What stood still: `compositor` (the program too), `encoders` (pictures came and weren't
    /// taken) or `captures` (none came).
    pub waited: &'static str,
}

/// A take records `canvas`'s program from now on.
pub fn start(canvas: Id) {
    FRAMES.lock().clear();
    GAPS.lock().clear();
    *HANDED.lock() = None;
    *ARRIVED.lock() = Some(HashMap::new());
    *PLACED.lock() = Some(HashMap::new());
    *CANVAS.lock() = Some(canvas);
}

pub fn stop() {
    *CANVAS.lock() = None;
    *PLACED.lock() = None;
    *ARRIVED.lock() = None;
    FRAMES.lock().clear();
}

/// `source`'s capture gave a picture, captured at `at_ns`. Any thread.
pub fn arrived(source: Id, at_ns: i64) {
    let mut all = ARRIVED.lock();
    let Some(all) = all.as_mut() else { return };
    let times = all.entry(source).or_default();
    times.push_back(at_ns);
    if times.len() > MOST {
        times.pop_front();
    }
}

/// The compositor hands a frame of `canvas`'s program over at `at_ns`, with what it drew.
pub fn handed(canvas: Id, at_ns: i64, drawn: &Arc<Drawn>) {
    if *CANVAS.lock() != Some(canvas) {
        return;
    }
    if let Some(before) = HANDED.lock().replace(at_ns)
        && at_ns - before > STALL_NS
    {
        GAPS.lock().push(Gap { of: None, from: before, to: at_ns });
    }
    let mut frames = FRAMES.lock();
    frames.push_back(Handed { at_ns, drawn: drawn.clone() });
    if frames.len() > MOST {
        frames.pop_front();
    }
}

/// `source`'s picture captured at `at_ns` is at `file_ns` in the files.
pub fn placed(source: Id, at_ns: i64, file_ns: i64) {
    let mut all = PLACED.lock();
    let Some(all) = all.as_mut() else { return };
    let places = all.entry(source).or_default();
    if let Some((before, _)) = places.back()
        && at_ns - before > STALL_NS
    {
        GAPS.lock().push(Gap { of: Some(source), from: *before, to: at_ns });
    }
    places.push_back((at_ns, file_ns));
    if places.len() > MOST {
        places.pop_front();
    }
}

fn place_of(source: Id, at_ns: i64) -> Option<i64> {
    let all = PLACED.lock();
    let places = all.as_ref()?.get(&source)?;
    let i = places.partition_point(|(at, _)| *at < at_ns);
    places.get(i).filter(|(at, _)| *at == at_ns).map(|p| p.1)
}

/// Whether where `source`'s pictures go around a frame of `frame_ns`, `age` old, isn't known yet: the one
/// in it, captured at `at_ns`, or those that come just after.
fn awaited(source: Id, at_ns: i64, frame_ns: i64, age: i64) -> bool {
    let all = PLACED.lock();
    let newest = all.as_ref().and_then(|a| a.get(&source)).and_then(|p| p.back().copied());
    newest.is_some_and(|(at, file)| at < at_ns || file < frame_ns + PAST_NS && age < IDLE_NS)
}

/// The time in the files of the newest of `source`'s pictures at `ns` there (or a hair later: places
/// on the grid are whole nanoseconds, one apart either way).
fn newest_at(source: Id, ns: i64) -> Option<i64> {
    const HAIR_NS: i64 = 100_000;
    let all = PLACED.lock();
    let places = all.as_ref()?.get(&source)?;
    let i = places.partition_point(|(_, file)| *file <= ns + HAIR_NS);
    i.checked_sub(1).map(|i| places[i].1)
}

/// The stalls in what went by until `before`. A screen where nothing moves gives no pictures either:
/// that's one only if the rest stood still with it.
fn stalls(before: i64) -> Vec<Stall> {
    let gaps: Vec<Gap> = {
        let mut all = GAPS.lock();
        let settled = all.iter().filter(|g| g.to <= before).copied().collect();
        all.retain(|g| g.to > before);
        settled
    };
    let mut files: Vec<Gap> = gaps.iter().filter(|g| g.of.is_some()).copied().collect();
    files.sort_by_key(|g| g.from);
    let mut out: Vec<Stall> = Vec::new();
    for g in &files {
        if out.last().is_some_and(|s| g.from < s.at_ns + s.len_ns) {
            continue;
        }
        // the files that were being written just before it
        let going: Vec<Id> = {
            let all = PLACED.lock();
            let lately =
                |p: &VecDeque<(i64, i64)>| p.iter().any(|(at, _)| (g.from - 1_000_000_000..=g.from).contains(at));
            all.iter().flatten().filter(|(_, p)| lately(p)).map(|(id, _)| *id).collect()
        };
        let mut span = (g.from, g.to);
        let all_missed = going.iter().all(|id| {
            let other = files.iter().find(|o| o.of == Some(*id) && o.from < span.1 && o.to > span.0);
            other.is_some_and(|o| {
                span = (span.0.max(o.from), span.1.min(o.to));
                true
            })
        });
        if !all_missed || span.1 - span.0 <= STALL_NS {
            continue;
        }
        let program = gaps.iter().any(|p| p.of.is_none() && p.to.min(span.1) - p.from.max(span.0) > STALL_NS / 2);
        let came = {
            let all = ARRIVED.lock();
            let inside = |t: &&i64| span.0 < **t && **t < span.1;
            going.iter().filter_map(|id| all.as_ref()?.get(id)).map(|t| t.iter().filter(inside).count()).sum::<usize>()
        };
        let waited = match (came > 2, program) {
            (true, _) => "encoders",
            (false, true) => "compositor",
            (false, false) if going.len() > 1 => "captures",
            // (one still screen)
            (false, false) => continue,
        };
        out.push(Stall { at_ns: span.0, len_ns: span.1 - span.0, waited });
    }
    out
}

/// Puts the program's frames on the grid its recording is on, and tells what each showed.
pub struct Keeper {
    grid: crate::own_outputs::Grid,
    /// How late each source's pictures were last said to be (ns).
    late: HashMap<Id, i64>,
    /// Each screen's pointer as last drawn, by its object.
    pointers: HashMap<Id, Pointer>,
    /// The system's pointer pictures kept, by their serial.
    pictures: HashMap<u64, u16>,
    /// Those to write into the take.
    pub new_pictures: Vec<(u16, PointerPicture)>,
    /// The stalls so far.
    pub stalls: Vec<Stall>,
}

impl Keeper {
    /// For a program at `fps`.
    pub fn new(fps: (u32, u32)) -> Keeper {
        Keeper {
            grid: crate::own_outputs::Grid::new(fps),
            late: HashMap::new(),
            pointers: HashMap::new(),
            pictures: HashMap::new(),
            new_pictures: Vec::new(),
            stalls: Vec::new(),
        }
    }

    /// The frames handed over by now (`all`: those of this moment too), each with its time (the
    /// program clock's, ns).
    pub fn take(&mut self, all: bool) -> Vec<(i64, Frame)> {
        let now = crate::clock::now_ns() as i64;
        for s in stalls(if all { i64::MAX } else { now - SETTLED_NS }) {
            tracing::warn!(
                ms = s.len_ns / 1_000_000,
                ago_ms = (now - s.at_ns) / 1_000_000,
                waited = s.waited,
                "raw recording: every file missed pictures at once"
            );
            self.stalls.push(s);
        }
        let ready: Vec<Handed> = {
            let mut frames = FRAMES.lock();
            let settled = |f: &&Handed| {
                let age = now - f.at_ns;
                let placed = || f.drawn.captured.iter().all(|(s, at)| !awaited(*s, *at, f.at_ns, age));
                all || age > LONGEST_NS || age > WAIT_NS && placed()
            };
            let n = frames.iter().take_while(settled).count();
            frames.drain(..n).collect()
        };
        let mut out = Vec::with_capacity(ready.len());
        for h in ready {
            if let Some((_, at)) = self.grid.place(h.at_ns) {
                out.push((at, self.frame(at, &h.drawn)));
            }
        }
        out
    }

    /// The stalls for `take.json`; `file_ms`: a moment of the program clock on the files' clock (`None`:
    /// paused then).
    pub fn stalls_doc(&self, file_ms: impl Fn(i64) -> Option<u64>) -> serde_json::Value {
        let of = |s: &Stall| {
            Some(serde_json::json!({ "at_ms": file_ms(s.at_ns)?, "len_ms": s.len_ns / 1_000_000, "waited": s.waited }))
        };
        self.stalls.iter().filter_map(of).collect()
    }

    fn frame(&mut self, at_ns: i64, drawn: &Drawn) -> Frame {
        let mut out = Frame::default();
        for (source, captured) in &drawn.captured {
            let Some(file) = place_of(*source, *captured) else { continue };
            // the picture its file has by then, as late as it was: said again only where the show had
            // another (one shown twice, one never shown)
            if let Some(late) = self.late.get(source)
                && newest_at(*source, at_ns - late) == Some(file)
            {
                continue;
            }
            let late = at_ns - file;
            self.late.insert(*source, late);
            out.late.push((*source, (late / 1_000) as i32));
        }
        for s in drawn.screens.iter().filter(|s| s.on_air) {
            let pointer = s.pointer.as_ref().map(|p| Pointer {
                at: p.at,
                opacity: p.opacity,
                tilt: p.tilt,
                shape: p.shape,
                picture: p.picture.as_ref().and_then(|picture| self.picture(picture)),
            });
            // (one that faded away is there, unseen: with none said, the Editor would show its own)
            let gone = || self.pointers.get(&s.object).map(|p| Pointer { opacity: 0.0, ..*p });
            let pointer = pointer.or_else(gone);
            if let Some(p) = pointer {
                self.pointers.insert(s.object, p);
            }
            out.screens.push(Screen { object: s.object, view: s.view, pointer });
        }
        let (w, h) = (drawn.size.0.max(1) as f32, drawn.size.1.max(1) as f32);
        let share = |s: &lightair_render::shrink::Shrunk| Shrunk { by: s.by, about: (s.about.0 / w, s.about.1 / h) };
        out.shrunk = drawn.shrunk.iter().map(|(id, s)| (*id, share(s))).collect();
        out
    }

    /// The number of a picture of the system's pointer in the take (`None`: it has enough of them).
    fn picture(&mut self, p: &lightair_platform::system_pointer::Picture) -> Option<u16> {
        if let Some(n) = self.pictures.get(&p.serial) {
            return Some(*n);
        }
        let n = self.pictures.len();
        if n >= MOST_PICTURES {
            return None;
        }
        self.pictures.insert(p.serial, n as u16);
        let side = lightair_platform::system_pointer::SIDE as u32;
        self.new_pictures.push((n as u16, PointerPicture { hot: p.hot, side, rgba: p.rgba.to_vec() }));
        Some(n as u16)
    }
}

#[cfg(test)]
mod tests;
