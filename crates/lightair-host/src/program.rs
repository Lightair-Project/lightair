//! The compositors' frames on their way to Lightair's outputs: each canvas's shape as its outputs
//! take it, and scenes the compositor draws for an output alone (the virtual camera's one scene).

use std::collections::HashMap;

use lightair_model::{Canvas, Id};
use parking_lot::Mutex;

/// A canvas's size and frame rate as its outputs take them (even sizes).
pub fn shape_of(canvas: &Canvas) -> (u32, u32, u32, u32) {
    (canvas.width.max(2) & !1, canvas.height.max(2) & !1, canvas.fps_num.max(1), canvas.fps_den.max(1))
}

/// Width, height and frame rate (numerator, denominator).
type Shape = (u32, u32, u32, u32);

static OUTPUT_SHAPES: Mutex<Option<HashMap<Id, Shape>>> = Mutex::new(None);

/// The shape of each canvas's output as it is now (an output outlives its canvas in the
/// document while another workspace opens).
pub fn set_output_shapes(shapes: Vec<(Id, (u32, u32, u32, u32))>) {
    *OUTPUT_SHAPES.lock() = Some(shapes.into_iter().collect());
}

/// Shapes of feeds that aren't canvases (a Studio take's sources), by their key.
static FEED_SHAPES: Mutex<Option<HashMap<Id, Shape>>> = Mutex::new(None);

/// `canvas`'s output's shape, when it has one (or a feed's: [`set_feed_shape`]).
pub fn output_shape(canvas: Id) -> Option<(u32, u32, u32, u32)> {
    if let Some(s) = FEED_SHAPES.lock().as_ref().and_then(|f| f.get(&canvas)) {
        return Some(*s);
    }
    OUTPUT_SHAPES.lock().as_ref()?.get(&canvas).copied()
}

/// The shape of a feed of frames that isn't a canvas's (`None`: it's gone).
pub fn set_feed_shape(key: Id, shape: Option<Shape>) {
    let mut f = FEED_SHAPES.lock();
    let f = f.get_or_insert_with(HashMap::new);
    match shape {
        Some(s) => f.insert(key, s),
        None => f.remove(&key),
    };
}

// ------------------------------------------------------------------ one scene for an output

/// A scene the compositor draws on its own for an output (the virtual camera's "one scene"), at
/// its canvas's size, whatever is on air. Its frames go to the outputs under `key` (a feed of
/// its own, not a canvas's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneTarget {
    pub key: Id,
    pub scene: Id,
    /// The canvas the scene is laid out in (whose compositor draws it).
    pub canvas: Id,
    /// The most frames a second it's drawn at (numerator, denominator).
    pub fps: (u32, u32),
    /// Sources drawn apart from the show instead (a raw recording's file of them): `scene` is then
    /// the id of a scene the compositor makes of them, not the document's.
    pub sheet: Option<Sheet>,
}

/// Sources drawn apart from the show for an output, each at its own picture's size in a place of
/// its own, see-through where they are: one filling it, or several side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet {
    /// Its size (even).
    pub size: (u32, u32),
    /// Each source and its box: left, top, width, height.
    pub places: std::sync::Arc<[(Id, [u32; 4])]>,
}

impl Sheet {
    /// `source` alone, filling a sheet of its picture's size.
    pub fn of(source: Id, size: (u32, u32)) -> Sheet {
        Sheet { size, places: [(source, [0, 0, size.0, size.1])].into() }
    }
}

static SCENE_TARGETS: Mutex<Vec<SceneTarget>> = Mutex::new(Vec::new());

/// The compositor of `target.canvas` draws `target.scene` for `target.key` from now on.
pub fn add_scene_target(target: SceneTarget) {
    let mut t = SCENE_TARGETS.lock();
    t.retain(|x| x.key != target.key);
    t.push(target);
}

/// Stops drawing the scene for `key`.
pub fn remove_scene_target(key: Id) {
    SCENE_TARGETS.lock().retain(|t| t.key != key);
}

/// The scenes `canvas`'s compositor draws for outputs. Any thread.
pub fn scene_targets(canvas: Id) -> Vec<SceneTarget> {
    SCENE_TARGETS.lock().iter().filter(|t| t.canvas == canvas).cloned().collect()
}

/// Hands `frame` (BGRA, complete on the GPU) over as the newest picture of the scene drawn for
/// `key`, the canvas's at `at_ns` (its clock's). Any thread.
#[cfg(any(target_os = "macos", windows))]
pub fn publish_scene(key: Id, frame: &crate::buffers::Buffer, at_ns: i64) {
    // the privacy cut's slate is kept to be sent in the program's place, not sent as it is
    if key == *privacy::SLATE_KEY {
        privacy::keep_slate(frame);
        return;
    }
    // (a raw recording's own pictures aren't sent: they're recorded as they are, and the take
    // keeps when the cut was on: `lightair_store::privacy_cuts`)
    if privacy::get().is_some() && !SCENE_TARGETS.lock().iter().any(|t| t.key == key && t.sheet.is_some()) {
        frames::to_outputs(key, &privacy::black_for(key), at_ns);
        return;
    }
    frames::to_outputs(key, frame, at_ns);
}

// ------------------------------------------------------------------ the privacy cut

/// The privacy cut: everything sent out (streams, recordings, the virtual camera, NDI) shows black
/// or a slate scene instead of the program, and the sound can be muted. Not part of the document
/// (never saved, never in undo, never on at launch): the app sets it here, and the frames on
/// their way to the outputs ([`publish`], [`publish_scene`]) and the audio mix ([`privacy::mutes_sound`])
/// read it. The compositors' own previews keep the real picture.
pub mod privacy {
    use std::sync::LazyLock;

    use lightair_model::Id;
    use parking_lot::Mutex;

    /// What the cut sends.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Cut {
        /// A scene sent in the program's place (`None`: black).
        pub slate: Option<Id>,
        /// The sound of every sent mix is muted.
        pub mute: bool,
    }

    /// The feed the slate scene is drawn for (its frames are kept, not sent).
    pub static SLATE_KEY: LazyLock<Id> = LazyLock::new(Id::new);

    static CUT: Mutex<Option<Cut>> = Mutex::new(None);

    /// The cut now, when it's on. Any thread.
    pub fn get() -> Option<Cut> {
        *CUT.lock()
    }

    /// Whether the cut is on and mutes the sound.
    pub fn mutes_sound() -> bool {
        get().is_some_and(|c| c.mute)
    }

    /// Turns the cut on (or changes it) or off (`None`); a slate is drawn by the primary
    /// canvas's compositor from now on.
    pub fn set(cut: Option<Cut>) {
        let was = std::mem::replace(&mut *CUT.lock(), cut);
        if was == cut {
            return;
        }
        match cut.and_then(|c| c.slate).zip(super::primary_canvas()) {
            Some((scene, canvas)) => {
                super::add_scene_target(super::SceneTarget { key: *SLATE_KEY, scene, canvas, fps: (30, 1), sheet: None })
            }
            None => super::remove_scene_target(*SLATE_KEY),
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            *sent::SLATE.lock() = None;
            if cut.is_none() {
                *sent::BLACKS.lock() = None;
            }
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub use sent::*;

    #[cfg(any(target_os = "macos", windows))]
    mod sent {
        use std::collections::HashMap;

        use super::*;
        use crate::buffers::Buffer;

        /// A buffer held across threads (reference counted; never written once finished).
        pub(super) struct Held(pub Buffer);
        // SAFETY: Lightair's buffers are reference counted thread-safely, and a finished picture
        // isn't written while it's held.
        unsafe impl Send for Held {}
        unsafe impl Sync for Held {}

        pub(super) static SLATE: Mutex<Option<Held>> = Mutex::new(None);
        pub(super) static BLACKS: Mutex<Option<HashMap<(u32, u32), Held>>> = Mutex::new(None);

        /// The slate scene's newest picture.
        pub fn keep_slate(frame: &Buffer) {
            *SLATE.lock() = Some(Held(frame.clone()));
        }

        /// A black picture the size of `key`'s output (or a small one when it's not known).
        pub fn black_for(key: Id) -> Buffer {
            let (w, h) = super::super::output_shape(key).map_or((16, 16), |s| (s.0, s.1));
            let mut blacks = BLACKS.lock();
            let blacks = blacks.get_or_insert_with(HashMap::new);
            let held = blacks.entry((w, h)).or_insert_with(|| {
                let mut rgba = vec![0u8; (w * h * 4) as usize];
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
                let buffer = crate::buffers::from_rgba(&rgba, w, h)
                    .or_else(|| crate::buffers::from_rgba(&[0, 0, 0, 255], 1, 1))
                    .expect("a black buffer");
                Held(buffer)
            });
            held.0.clone()
        }

        /// What goes to `canvas`'s outputs in place of its program `frame` while the cut is on: the
        /// slate (on the primary canvas, once it's drawn) or black.
        pub fn replacement(canvas: Id, cut: &Cut) -> Buffer {
            if cut.slate.is_some()
                && super::super::primary_canvas() == Some(canvas)
                && let Some(s) = SLATE.lock().as_ref()
            {
                return s.0.clone();
            }
            black_for(canvas)
        }
    }
}

// ------------------------------------------------------------------ each canvas's program

#[cfg(any(target_os = "macos", windows))]
pub use frames::{hdr_of, newest, newest_hdr, publish, publish_hdr, withdraw};

#[cfg(any(target_os = "macos", windows))]
mod frames {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use lightair_model::Id;
    use parking_lot::Mutex;

    use crate::buffers::Buffer;

    /// A compositor frame older than this is stale ([`newest`] with `fresh`).
    const STALE: Duration = Duration::from_millis(500);

    /// A finished frame and when it was handed over.
    struct Published {
        buffer: Buffer,
        at: Instant,
    }

    /// The newest finished program picture of each canvas.
    struct Programs(Option<HashMap<Id, Published>>);

    // SAFETY: Lightair's buffers are reference counted thread-safely, and a finished picture
    // isn't written while it's handed over.
    unsafe impl Send for Programs {}
    unsafe impl Sync for Programs {}

    static PROGRAMS: Mutex<Programs> = Mutex::new(Programs(None));

    /// The newest frame of each HDR canvas as drawn (beside its SDR picture in [`PROGRAMS`]).
    static HDR: Mutex<Programs> = Mutex::new(Programs(None));

    /// The float frames handed over lately, by the SDR picture drawn with each (its address).
    static PAIRS: Mutex<Pairs> = Mutex::new(Pairs(Vec::new()));

    struct Pairs(Vec<(usize, Buffer)>);

    // SAFETY: as `Programs`
    unsafe impl Send for Pairs {}

    /// How many pairs are kept: more than the frames an encoder's queue holds.
    const PAIRS_KEPT: usize = 16;

    /// A buffer's address (what tells two buffers apart while both are held).
    fn address(b: &Buffer) -> usize {
        #[cfg(target_os = "macos")]
        let p = objc2_core_foundation::CFRetained::as_ptr(b).as_ptr() as usize;
        #[cfg(windows)]
        let p = std::sync::Arc::as_ptr(b) as *const () as usize;
        p
    }

    /// An HDR canvas's newest frame (16-bit float RGBA, its output signal: PQ or HLG in BT.2020,
    /// tagged so; complete on the GPU), handed over with the SDR picture drawn from it (`sdr`, handed over next with [`publish`]); `None`: the canvas isn't HDR,
    /// or had no float buffer free. Any thread.
    pub fn publish_hdr(canvas: Id, sdr: &Buffer, frame: Option<&Buffer>) {
        let mut hdr = HDR.lock();
        match frame {
            Some(f) => {
                hdr.0
                    .get_or_insert_with(HashMap::new)
                    .insert(canvas, Published { buffer: f.clone(), at: Instant::now() });
                let mut pairs = PAIRS.lock();
                pairs.0.retain(|(a, _)| *a != address(sdr));
                pairs.0.push((address(sdr), f.clone()));
                if pairs.0.len() > PAIRS_KEPT {
                    pairs.0.remove(0);
                }
            }
            None => {
                if let Some(m) = hdr.0.as_mut() {
                    m.remove(&canvas);
                }
            }
        }
    }

    /// The float frame drawn with the SDR picture `sdr` (an HDR canvas's, handed over lately).
    pub fn hdr_of(sdr: &Buffer) -> Option<Buffer> {
        let a = address(sdr);
        PAIRS.lock().0.iter().rev().find(|(k, _)| *k == a).map(|(_, b)| b.clone())
    }

    /// `canvas`'s newest HDR frame ([`publish_hdr`]) handed over in the last half second.
    pub fn newest_hdr(canvas: Id) -> Option<Buffer> {
        let hdr = HDR.lock();
        let p = hdr.0.as_ref()?.get(&canvas)?;
        (p.at.elapsed() < STALE).then(|| p.buffer.clone())
    }

    /// Hands `frame` (BGRA, complete on the GPU) over as `canvas`'s newest program picture, to
    /// Lightair's outputs and anything drawing it. `at_ns`: its time on the canvas's clock, which is
    /// its place in what's recorded and streamed. `drawn` is what's in it beyond the document,
    /// which a raw take keeps. Any thread.
    pub fn publish(canvas: Id, frame: &Buffer, at_ns: i64, drawn: &std::sync::Arc<crate::show::Drawn>) {
        crate::take_views::handed(canvas, at_ns, drawn);
        PROGRAMS
            .lock()
            .0
            .get_or_insert_with(HashMap::new)
            .insert(canvas, Published { buffer: frame.clone(), at: Instant::now() });
        // (the real picture is kept for what shows it here; the outputs get the privacy cut's)
        match super::privacy::get() {
            Some(cut) => crate::own_outputs::frame_at(canvas, &super::privacy::replacement(canvas, &cut), at_ns, None),
            None => crate::own_outputs::frame_at(canvas, frame, at_ns, None),
        }
    }

    /// `frame` to Lightair's own outputs as `key`'s newest picture.
    pub(super) fn to_outputs(key: Id, frame: &Buffer, at_ns: i64) {
        crate::own_outputs::frame_at(key, frame, at_ns, None);
    }

    /// Forgets `canvas`'s picture (its compositor stopped).
    pub fn withdraw(canvas: Id) {
        if let Some(p) = PROGRAMS.lock().0.as_mut() {
            p.remove(&canvas);
        }
        if let Some(p) = HDR.lock().0.as_mut() {
            p.remove(&canvas);
        }
    }

    /// `canvas`'s newest picture; with `fresh`, only one handed over in the last half second.
    pub fn newest(canvas: Id, fresh: bool) -> Option<Buffer> {
        let programs = PROGRAMS.lock();
        let p = programs.0.as_ref()?.get(&canvas)?;
        (!fresh || p.at.elapsed() < STALE).then(|| p.buffer.clone())
    }

    /// Whether something records or streams `canvas`'s program: Lightair's own encoders. Any
    /// thread.
    pub fn in_use(canvas: Id) -> bool {
        crate::own_outputs::uses(canvas)
    }
}

#[cfg(any(target_os = "macos", windows))]
pub use frames::in_use;

/// The primary canvas (the document's first), as the show has it now.
pub fn primary_canvas() -> Option<Id> {
    crate::show::snapshot().and_then(|s| s.workspace.canvases.first().map(|c| c.id))
}

// ------------------------------------------------------------------ the primary canvas's frames

/// Counts of the primary canvas's compositor frames, for the stats.
#[derive(Default)]
struct Counts {
    total: u32,
    /// Frames that were late against the canvas's clock: those that took longer to draw than
    /// their period, and the ticks skipped because the compositor was still behind.
    lagged: u32,
    /// How long a frame takes to draw (ms), smoothed.
    average_ms: f64,
    /// When the frames of the last second were drawn.
    recent: std::collections::VecDeque<std::time::Instant>,
}

static COUNTS: Mutex<Option<Counts>> = Mutex::new(None);

/// The compositor found itself `missed` canvas ticks behind (those frames are dropped, not caught
/// up): counted as lagged for the primary canvas. The compositor's thread.
pub fn count_skipped(canvas: Id, missed: u32) {
    if missed == 0 || primary_canvas() != Some(canvas) {
        return;
    }
    let mut c = COUNTS.lock();
    let c = c.get_or_insert_with(Counts::default);
    c.lagged = c.lagged.wrapping_add(missed);
}

/// The compositor drew a frame of `canvas`'s program in `took` (its period `period`): counted
/// for the primary canvas. The compositor's thread.
pub fn count_frame(canvas: Id, took: std::time::Duration, period: std::time::Duration) {
    if primary_canvas() != Some(canvas) {
        return;
    }
    let now = std::time::Instant::now();
    let mut c = COUNTS.lock();
    let c = c.get_or_insert_with(Counts::default);
    c.total = c.total.wrapping_add(1);
    if took > period {
        c.lagged = c.lagged.wrapping_add(1);
    }
    let ms = took.as_secs_f64() * 1000.0;
    c.average_ms = if c.total == 1 { ms } else { c.average_ms * 0.95 + ms * 0.05 };
    c.recent.push_back(now);
    while c.recent.front().is_some_and(|t| now.duration_since(*t) > std::time::Duration::from_secs(1)) {
        c.recent.pop_front();
    }
}

/// The primary canvas's frames: frames a second now, how long one takes to draw (ms), how many
/// so far, and how many took longer than their period.
pub fn frame_stats() -> (f64, f64, u32, u32) {
    let c = COUNTS.lock();
    let Some(c) = c.as_ref() else { return (0.0, 0.0, 0, 0) };
    let fps = match (c.recent.front(), c.recent.back()) {
        (Some(a), Some(b)) if c.recent.len() > 1 && b > a => {
            (c.recent.len() - 1) as f64 / b.duration_since(*a).as_secs_f64()
        }
        _ => 0.0,
    };
    (fps, c.average_ms, c.total, c.lagged)
}
