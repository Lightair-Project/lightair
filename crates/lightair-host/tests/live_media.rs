//! Media sources on Lightair's own reader, over files made in the test (VP9 pictures that carry
//! their own number, a sine for sound): a file's pictures come in order and its sound as long
//! as it is, it ends and clears or keeps its last picture, loops without stopping, plays its
//! sound at the speed asked for, says why it can't be read, and a stinger's frames come in
//! order with their times. macOS only (the media runtime is the platform's).
//!
//! A source plays in real time on threads of its own, so these tests watch it (a poll of a
//! couple of milliseconds, with a deadline that only a hang reaches) and check what came out,
//! never how fast. A source that falls behind its clock (a busy machine) skips the pictures that
//! fell due meanwhile, and the poll may miss some too, so no test wants more than a few, or one
//! exact frame after a start or a wrap: they check the order, and which half of the clip a
//! picture falls in. The reader giving up on a file is told apart by its log line: a test fails
//! if the reader gave up on a file it should play. A test that looks at the pictures shown
//! first lets one picture through a source (see [`pictures_are_published`]).
#![cfg(target_os = "macos")]

mod support;

use std::io::Write;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use lightair_host::frames;
use lightair_host::media::state;
use lightair_host::media_runtime::{MediaRuntime, Settings};
use lightair_host::media_source::{self, CantRead, FileFrames};
use lightair_model::Id;
use parking_lot::Mutex;
use serde_json::json;

use support::{FPS, RATE, W, number_of};

/// How long a test waits for something that must happen (a hang, not a measure of speed).
const DEADLINE: Duration = Duration::from_secs(20);

/// What a source's log said while it started.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A source over `settings`, started (on this thread, so its log is caught here), with the sound
/// it gives collected.
struct Source {
    id: Id,
    media: MediaRuntime,
    sound: Arc<Mutex<Vec<f32>>>,
    log: Log,
    /// The frame numbers shown so far, each change of picture once.
    shown: Vec<usize>,
    count: u64,
}

fn start(settings: serde_json::Value) -> Source {
    let id = Id::new();
    let sound: Arc<Mutex<Vec<f32>>> = Arc::default();
    let into = sound.clone();
    let to: lightair_host::media_runtime::SoundTo = Arc::new(move |s: &[f32], rate: u32| {
        assert_eq!(rate, RATE, "sound comes at the engine's rate");
        into.lock().extend_from_slice(s);
    });
    let media = MediaRuntime::with_sound_to(id, Settings::from_json(&settings), RATE, to);
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    tracing::subscriber::with_default(subscriber, || media.activate());
    Source { id, media, sound, log, shown: Vec::new(), count: 0 }
}

impl Source {
    /// Looks at the newest picture; the frame number it is, if it's one not seen yet.
    fn look(&mut self) {
        let Some((buffer, count)) = frames::latest(self.id) else { return };
        if count == self.count {
            return;
        }
        self.count = count;
        // SAFETY: the buffer's one reference is handed to the pixel buffer, which releases it
        let picture = unsafe {
            lightair_render::texture::PixelBuffer::from_raw(
                objc2_core_foundation::CFRetained::into_raw(buffer).as_ptr().cast(),
            )
        }
        .expect("a pixel buffer");
        let rgba = picture.rgba().expect("its pixels");
        self.shown.push(number_of(&rgba, picture.size().0));
    }

    /// Watches until `done` says so.
    fn watch(&mut self, what: &str, mut done: impl FnMut(&Source) -> bool) {
        let end = Instant::now() + DEADLINE;
        loop {
            self.look();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "{what}: never happened; shown {:?}", self.shown);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn sound_frames(&self) -> usize {
        self.sound.lock().len() / 2
    }

    fn assert_the_reader_played_it(&self) {
        let log = String::from_utf8_lossy(&self.log.0.lock()).into_owned();
        assert!(!log.contains("can't play it"), "the reader gave up on the file: {log}");
        assert_eq!(media_source::cant_read(self.id), None);
    }
}

/// Whether this machine publishes a source's pictures, with the way there made ready: `false`,
/// and the test skipped, on a machine without a GPU, where the clips' software-decoded pictures
/// can't be converted, as the compositor can't draw.
///
/// The first picture a process converts waits for the GPU device and the converter's pipelines
/// (past a clip's length on CI's virtual machines), and a source playing in real time
/// skips the frames that fell due meanwhile: a test would see a few or none of them. So one
/// source plays here until its first picture is shown, once for every test, as the app's GPU is
/// up before any source plays.
fn pictures_are_published() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    let ready = *READY.get_or_init(|| {
        if lightair_render::shared_gpu().is_err() {
            return false;
        }
        let dir = tempfile::tempdir().unwrap();
        // without an encoder the tests skip themselves
        if let Some(path) = support::numbered_clip(dir.path(), "first.mp4", 10, false) {
            let mut s = start(json!({ "local_file": path.to_str().unwrap(), "looping": true }));
            s.watch("a first picture", |s| !s.shown.is_empty());
        }
        true
    });
    if !ready {
        eprintln!("no GPU here: pictures aren't published; skipped");
    }
    ready
}

/// The frames in [`play_to_the_end`]'s clip (1.6 s).
const PLAYED: usize = 48;

/// Plays a clip of [`PLAYED`] frames with sound to its end under `settings` and says how it went.
fn play_to_the_end(extra: serde_json::Value) -> Option<Source> {
    if !pictures_are_published() {
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = support::numbered_clip(dir.path(), "play.mp4", PLAYED, true)?;
    let mut settings = json!({ "local_file": path.to_str().unwrap() });
    settings.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let mut s = start(settings);
    s.watch("the source ends", |s| s.media.state() == state::ENDED);
    s.assert_the_reader_played_it();
    // the pictures in order, none twice, from the start of the file on into its second half
    // (a busy machine starts a few frames in and skips some on the way)
    assert!(s.shown.windows(2).all(|w| w[0] < w[1]), "in order, none twice: {:?}", s.shown);
    assert!(s.shown.first().is_some_and(|&k| k < PLAYED / 2), "from the start: {:?}", s.shown);
    assert!(s.shown.last().is_some_and(|&k| k >= PLAYED / 2), "on to the end: {:?}", s.shown);
    // the sound as long as the file, and the tone it carries
    let want = PLAYED * RATE as usize / FPS as usize;
    let got = s.sound_frames();
    assert!(got.abs_diff(want) <= want / 20, "{got} frames of sound for a file with {want}");
    let sound = s.sound.lock();
    let rms = (sound.iter().map(|v| v * v).sum::<f32>() / sound.len() as f32).sqrt();
    // 12 000 of 32 768 at its peak: 0.26 rms
    assert!((0.18..0.34).contains(&rms), "the sine's own level, not silence or noise: {rms}");
    drop(sound);
    Some(s)
}

#[test]
fn a_media_source_plays_its_pictures_in_order_and_its_sound_then_ends_showing_nothing() {
    let Some(s) = play_to_the_end(json!({})) else { return };
    // clear_on_media_end is on unless the settings say not: at the end it shows nothing
    let end = Instant::now() + DEADLINE;
    while frames::has(s.id) {
        assert!(Instant::now() < end, "the last picture was never cleared");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn with_clear_on_media_end_off_the_last_picture_stays_after_the_end() {
    let Some(mut s) = play_to_the_end(json!({ "clear_on_media_end": false })) else { return };
    s.look();
    assert!(frames::has(s.id), "its last picture is still there");
    // even after a busy machine skipped pictures on the way: the file's own last, not one short
    assert_eq!(s.shown.last(), Some(&(PLAYED - 1)), "and it is the file's last frame: {:?}", s.shown);
}

#[test]
fn a_looping_media_source_goes_round_again_with_its_pictures_and_its_sound() {
    if !pictures_are_published() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // 40 frames (1.3 s): half a round is more than a busy machine skips round a wrap
    let frames = 40;
    let Some(path) = support::numbered_clip(dir.path(), "loop.mp4", frames, true) else { return };
    let mut s = start(json!({ "local_file": path.to_str().unwrap(), "looping": true }));
    let wraps = |s: &Source| s.shown.windows(2).filter(|w| w[1] < w[0]).count();
    s.watch("two rounds", |s| wraps(s) >= 2 && s.sound_frames() > frames * RATE as usize / FPS as usize);
    s.assert_the_reader_played_it();
    assert_eq!(s.media.state(), state::PLAYING, "a loop doesn't end");
    // the frames only ever go back to wrap round: from the end of the file to its start. Within a
    // round they come in order, so a step back anywhere else (or a round started midway) fails.
    for w in s.shown.windows(2).filter(|w| w[1] < w[0]) {
        assert!(
            w[0] >= frames / 2 && w[1] < frames / 2,
            "round after round: the last frames, then the first: {:?}",
            s.shown
        );
    }
}

#[test]
fn at_200_percent_a_media_source_plays_its_sound_in_half_the_length() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = support::numbered_clip(dir.path(), "fast.mp4", 30, true) else { return };
    let mut s = start(json!({ "local_file": path.to_str().unwrap(), "speed_percent": 200 }));
    s.watch("the source ends", |s| s.media.state() == state::ENDED);
    s.assert_the_reader_played_it();
    let got = s.sound_frames();
    let want = RATE as usize / 2;
    assert!(got.abs_diff(want) <= want / 10, "{got} frames of sound for a second played twice as fast");
    assert!(s.shown.windows(2).all(|w| w[0] < w[1]), "pictures still in order: {:?}", s.shown);
}

#[test]
fn a_stingers_frames_come_in_order_with_their_own_times_and_the_files_length() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) = support::numbered_clip(dir.path(), "stinger.mp4", 30, false) else { return };
    let mut frames = FileFrames::open(path.to_str().unwrap()).unwrap();
    assert!(frames.duration_ms().abs_diff(1_000) <= 2, "{} ms", frames.duration_ms());
    let mut got = Vec::new();
    while let Some((ms, shot)) = frames.next_shot().unwrap() {
        got.push((number_of(&shot.picture.rgba(), W), ms));
        assert!(got.len() <= 30, "it ends");
    }
    let want: Vec<(usize, u32)> = (0..30).map(|k| (k, (k as u32 * 1000) / 30)).collect();
    assert_eq!(got, want, "every frame once, each at its own time");
}

#[test]
fn what_cant_be_read_is_said_for_the_reason_it_cant() {
    let dir = tempfile::tempdir().unwrap();
    let Some(clip) = support::numbered_clip(dir.path(), "ok.mp4", 12, false) else { return };
    let reason = |bytes: &[u8], name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        match FileFrames::open(path.to_str().unwrap()) {
            Err(e) => CantRead::of(&e),
            Ok(_) => panic!("{name} opened"),
        }
    };
    let missing = FileFrames::open(dir.path().join("nothing.mp4").to_str().unwrap()).err().unwrap();
    assert_eq!(CantRead::of(&missing), Some(CantRead::Missing));

    // an AVI's header (a format Lightair doesn't read)
    let mut avi = b"RIFF".to_vec();
    avi.extend_from_slice(&4096u32.to_le_bytes());
    avi.extend_from_slice(b"AVI LIST");
    avi.extend_from_slice(&[0u8; 4000]);
    assert_eq!(reason(&avi, "old.avi"), Some(CantRead::Unsupported("AVI".into())));

    // bytes that are no media at all
    assert_eq!(reason(&[7u8; 5000], "noise.mp4"), Some(CantRead::Unsupported("unknown".into())));

    // a codec nothing here decodes: the same file said to hold RealVideo (in every copy of the
    // movie's boxes the file keeps)
    let mut other = std::fs::read(&clip).unwrap();
    for k in 0..other.len() - 4 {
        match &other[k..k + 4] {
            b"vp09" => other[k..k + 4].copy_from_slice(b"rv40"),
            b"vpcC" => other[k..k + 4].copy_from_slice(b"skip"),
            _ => {}
        }
    }
    assert_eq!(reason(&other, "other.mp4"), Some(CantRead::NoDecoder("rv40".into())));

    // a file cut off inside its first boxes: nothing in it can be read
    let whole = std::fs::read(&clip).unwrap();
    assert_eq!(reason(&whole[..40], "cut.mp4"), Some(CantRead::Damaged { partly: false }));
}

#[test]
fn a_source_whose_file_is_missing_says_so_for_the_source_and_for_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.mp4");
    let s = start(json!({ "local_file": path.to_str().unwrap() }));
    let end = Instant::now() + DEADLINE;
    while media_source::cant_read(s.id) != Some(CantRead::Missing) {
        assert!(Instant::now() < end, "never said: {:?}", media_source::cant_read(s.id));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(media_source::cant_read_input(path.to_str().unwrap()), Some(CantRead::Missing));
    assert_ne!(s.media.state(), state::PLAYING);
    // once it's gone nothing is said about it
    let id = s.id;
    drop(s);
    assert_eq!(media_source::cant_read(id), None);
}

#[test]
fn a_file_with_damage_in_it_plays_what_could_be_read_and_says_it_is_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let Some(clip) = support::numbered_clip_fast_start(dir.path(), "whole.mp4", 30) else { return };
    // junk where another box should begin, after the last
    let mut bytes = std::fs::read(&clip).unwrap();
    bytes.extend_from_slice(&[0xFF; 64]);
    let damaged = dir.path().join("damaged.mp4");
    std::fs::write(&damaged, bytes).unwrap();
    let shows = pictures_are_published();
    let mut s = start(json!({ "local_file": damaged.to_str().unwrap() }));
    let partly = Some(CantRead::Damaged { partly: true });
    assert_eq!(media_source::cant_read(s.id), partly);
    assert_eq!(media_source::cant_read_input(damaged.to_str().unwrap()), partly);
    assert!(partly.as_ref().is_some_and(CantRead::plays));
    assert_eq!(s.media.state(), state::PLAYING, "it plays what is there");
    if !shows {
        return;
    }
    s.watch("some of it plays", |s| s.shown.len() >= 3);
    assert!(s.shown.windows(2).all(|w| w[0] < w[1]), "{:?}", s.shown);
}
