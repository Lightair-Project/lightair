//! A stinger transition's video for the compositor.
//!
//! A [`Player`] decodes its file on a thread of its own: Lightair's own reader first
//! ([`lightair_host::media_source::FileFrames`]: WebM with VP9 alpha, HEVC with alpha and
//! ProRes 4444 on macOS, everything the reader reads, alpha kept straight and exact), then
//! (macOS) AVFoundation and VideoToolbox (`lightair_host::media_player::Frames`), then the
//! `ffmpeg` tool ([`lightair_host::ffmpeg_media::Frames`]) for what neither reads. A hardware
//! decoder's picture is drawn by the renderer with no copy; a software decoder's is converted on
//! the GPU. It starts reading when it's made, so the first frames are ready when a switch
//! starts; it keeps a few frames ahead and hands the one for a time. After a switch it's rewound
//! for the next. A file nothing reads is `failed`: the compositor steps aside for that switch and
//! draws nothing, for the video's length when it can be told, and
//! `lightair_host::media_source::cant_read_input` says why.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

use lightair_host::media_source::{self, CantRead};
use lightair_render::scene::Shot;
use parking_lot::{Condvar, Mutex};

/// A stinger's frame, as decoded.
#[derive(Clone)]
pub(crate) enum Frame {
    /// Ready for the renderer (straight alpha).
    Shot(Shot),
    /// One of Lightair's own pictures (the `ffmpeg` tool's, Windows).
    #[cfg(windows)]
    Buffer(lightair_host::buffers::Buffer),
}

/// A stinger's frame as the renderer draws it.
pub(crate) fn shot(frame: Frame) -> Option<Shot> {
    match frame {
        Frame::Shot(s) => Some(s),
        #[cfg(windows)]
        Frame::Buffer(b) => crate::buffer_gpu::shot(&b, false),
    }
}

/// A pixel buffer (AVFoundation's or the tool's frame) as a stinger's frame.
#[cfg(target_os = "macos")]
fn of_buffer(frame: lightair_render::texture::PixelBuffer) -> Frame {
    let size = frame.size();
    Frame::Shot(Shot { size, picture: lightair_render::media::Picture::Buffer(frame), premultiplied: false })
}

/// Where a stinger's frames come from.
enum Reader {
    /// Lightair's own reader.
    Own(Box<media_source::FileFrames>),
    #[cfg(target_os = "macos")]
    Av(lightair_host::media_player::Frames),
    Ff(lightair_host::ffmpeg_media::Frames),
}

impl Reader {
    /// The first reader that reads `path`, or why Lightair's own can't (`None`: it says nothing
    /// about the file).
    fn open(path: &str) -> Result<Reader, Option<CantRead>> {
        let why = match media_source::FileFrames::open(path) {
            Ok(f) => return Ok(Reader::Own(Box::new(f))),
            Err(e) => {
                tracing::info!(path, "compositor: Lightair's reader can't read the stinger ({e}); trying the others");
                CantRead::of(&e)
            }
        };
        #[cfg(target_os = "macos")]
        if let Some(f) = lightair_host::media_player::Frames::open(path) {
            return Ok(Reader::Av(f));
        }
        match lightair_host::ffmpeg_media::Frames::open(path) {
            Some(f) => Ok(Reader::Ff(f)),
            None => Err(why),
        }
    }

    fn duration_ms(&self) -> u32 {
        match self {
            Reader::Own(f) => f.duration_ms(),
            #[cfg(target_os = "macos")]
            Reader::Av(f) => f.duration_ms,
            Reader::Ff(f) => f.duration_ms,
        }
    }

    fn next_frame(&mut self) -> Option<(u32, Frame)> {
        match self {
            Reader::Own(f) => match f.next_shot() {
                Ok(next) => next.map(|(at, s)| (at, Frame::Shot(s))),
                Err(e) => {
                    tracing::warn!("compositor: the stinger stopped reading: {e}");
                    None
                }
            },
            #[cfg(target_os = "macos")]
            Reader::Av(f) => f.next_frame().map(|(at, b)| (at, of_buffer(b))),
            #[cfg(target_os = "macos")]
            Reader::Ff(f) => f.next_frame().map(|(at, b)| (at, of_buffer(b))),
            #[cfg(windows)]
            Reader::Ff(f) => f.next_frame().map(|(at, b)| (at, Frame::Buffer(b))),
        }
    }
}

/// Frames decoded ahead of the one shown (the decoder's own buffers: few, so it isn't held up).
const AHEAD: usize = 3;

pub(crate) struct Player {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    quit: bool,
    /// Bumped to read from the start again.
    run: u64,
    /// The frames read for `run`, oldest first: (time in ms, frame). The first is the one shown.
    frames: VecDeque<(u32, Frame)>,
    /// The file's end was reached in `run`.
    ended: bool,
    /// Nothing here reads the file.
    failed: bool,
    /// The video's length, once known.
    duration_ms: Option<u32>,
}

impl Player {
    /// Starts reading the stinger at `path`.
    pub(crate) fn new(path: &str) -> Player {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), wake: Condvar::new() });
        let thread = std::thread::Builder::new()
            .name("lightair-compose-stinger".into())
            .spawn({
                let shared = shared.clone();
                let path = path.to_string();
                move || read(&path, &shared)
            })
            .map_err(|e| tracing::error!(%e, "compositor: no thread for a stinger"))
            .ok();
        if thread.is_none() {
            shared.state.lock().failed = true;
        }
        Player { shared, thread }
    }

    /// Nothing here reads the file.
    pub(crate) fn failed(&self) -> bool {
        self.shared.state.lock().failed
    }

    /// The video's length, once the file is open (or, for one nothing reads, what a probe says
    /// it is).
    pub(crate) fn duration_ms(&self) -> Option<u32> {
        self.shared.state.lock().duration_ms
    }

    /// The frame for `at_ms` into the video: the newest decoded at or before it (the first until
    /// then); `None` before the first is decoded.
    pub(crate) fn frame(&self, at_ms: u32) -> Option<Frame> {
        let mut s = self.shared.state.lock();
        while s.frames.len() > 1 && s.frames[1].0 <= at_ms {
            s.frames.pop_front();
        }
        let frame = s.frames.front().map(|(_, f)| f.clone());
        // room for the next ones
        self.shared.wake.notify_all();
        frame
    }

    /// Reads from the start again (the switch it played is over).
    pub(crate) fn rewind(&self) {
        let mut s = self.shared.state.lock();
        s.run += 1;
        s.frames.clear();
        s.ended = false;
        self.shared.wake.notify_all();
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.state.lock().quit = true;
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The reading thread: opens the file for each run and keeps [`AHEAD`] frames past the shown
/// one, until the end.
fn read(path: &str, shared: &Shared) {
    // the run the open reader is for (none yet)
    let mut reading: Option<u64> = None;
    let mut frames: Option<Reader> = None;
    loop {
        let run = {
            let mut s = shared.state.lock();
            loop {
                if s.quit {
                    return;
                }
                if reading != Some(s.run) {
                    break;
                }
                if frames.is_some() && !s.ended && s.frames.len() <= AHEAD {
                    break;
                }
                shared.wake.wait(&mut s);
            }
            s.run
        };
        if reading != Some(run) {
            // from the start, for this run
            reading = Some(run);
            // the old reader goes first (on macOS, its decoder)
            #[allow(clippy::drop_non_drop)]
            drop(frames.take());
            let opened = Reader::open(path);
            let why = opened.as_ref().err().cloned().flatten();
            frames = opened.ok();
            let mut s = shared.state.lock();
            match &frames {
                Some(f) => {
                    s.failed = false;
                    s.duration_ms = Some(f.duration_ms());
                    media_source::note(None, path, None);
                }
                None if !s.failed => {
                    tracing::warn!(path, ?why, "compositor: nothing here reads the stinger; its switches aren't drawn");
                    media_source::note(None, path, why.or(Some(CantRead::Damaged { partly: false })));
                    s.failed = true;
                    s.ended = true;
                    drop(s);
                    // its length, for how long the compositor steps aside
                    let duration = lightair_render::media::probe(Path::new(path))
                        .ok()
                        .map(|p| p.duration_ms.min(u32::MAX as u64) as u32);
                    shared.state.lock().duration_ms = duration;
                }
                None => s.ended = true,
            }
            continue;
        }
        let next = frames.as_mut().and_then(Reader::next_frame);
        let mut s = shared.state.lock();
        if s.run != run {
            continue;
        }
        match next {
            Some(frame) => s.frames.push_back(frame),
            None => {
                s.ended = true;
                frames = None;
            }
        }
    }
}
