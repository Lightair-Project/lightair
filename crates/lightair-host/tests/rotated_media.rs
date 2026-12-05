//! A video file with a rotation stored in it (a phone's portrait clip) is read upright: the
//! frames of Lightair's own reader (H.264 decoded by VideoToolbox, VP9 in software; clips made
//! in the test, the rotation stored in the track header as a phone does) come out at the turned
//! size with the picture the right way round. macOS only.
//!
//! A clip that gives no frame is told apart in the failure: what the reader itself decoded from
//! it (how many frames, as what pictures), what the media code logged, and whether this is a
//! virtual machine (CI's Macs are). On a virtual machine, where VideoToolbox now and then fails
//! one decoder, a clip the reader decodes whole is said and tried once more, not failed.
#![cfg(target_os = "macos")]

mod support;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What the media code logged while the test ran, from every thread (the decoder's included).
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Frames in each of the support module's quarter clips.
const CLIP_FRAMES: usize = 10;

/// Whether this is a virtual machine (CI's Macs are): `None` when it can't be told.
fn virtual_machine() -> Option<bool> {
    let out = std::process::Command::new("sysctl").args(["-n", "kern.hv_vmm_present"]).output().ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// Why `path` gave no frame, as far as can be seen from here: the frames the reader decodes
/// from it as GPU pictures (the first one's pixel format and whether it is in an IOSurface,
/// which a stinger's picture needs) and as CPU pictures; and whether the reader decodes every
/// frame of it as GPU pictures a stinger can draw.
fn why_no_frame(path: &Path) -> (String, bool) {
    use lightair_media::decode::{Pixels, VideoOptions};
    // what was decoded, and whether it was every frame, drawable
    let decoded = |gpu: bool| -> (String, bool) {
        let started = Instant::now();
        let media = match lightair_media::reader::open(path) {
            Ok(m) => m,
            Err(e) => return (format!("doesn't open ({e})"), false),
        };
        let mut video = match media.video_streaming(VideoOptions { gpu, keep_depth: true }) {
            Ok(v) => v,
            Err(e) => return (format!("no decoder ({e})"), false),
        };
        let (mut frames, mut first, mut drawable) = (0, String::from("none"), false);
        loop {
            match video.next_frame() {
                Ok(Some(f)) => {
                    if frames == 0 {
                        (first, drawable) = match &f.image.pixels {
                            Pixels::PixelBuffer(b) => {
                                use objc2_core_video::{CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType};
                                let format = CVPixelBufferGetPixelFormatType(b.buffer()).to_be_bytes();
                                let surface = CVPixelBufferGetIOSurface(Some(b.buffer())).is_some();
                                let said = String::from_utf8_lossy(&format);
                                (format!("a pixel buffer, '{said}', IOSurface: {surface}"), surface)
                            }
                            Pixels::Cpu(_) => ("a CPU picture".into(), true),
                        };
                    }
                    frames += 1;
                }
                Ok(None) => break,
                Err(e) => return (format!("{frames} frames, then {e} (first: {first})"), false),
            }
        }
        (format!("{frames} frames in {:?} (first: {first})", started.elapsed()), frames == CLIP_FRAMES && drawable)
    };
    let (gpu, readable) = decoded(true);
    let (cpu, _) = decoded(false);
    let vm = match virtual_machine() {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    };
    (format!("the reader decodes, as GPU pictures: {gpu}; as CPU pictures: {cpu}; virtual machine: {vm}"), readable)
}

/// The frames of Lightair's reader (a stinger's, `FileFrames`) come out turned upright, from the
/// hardware decoder's pictures and from the software decoder's alike.
#[test]
fn reader_frames_of_a_rotated_file_come_upright() {
    let log = Log::default();
    let writer = log.clone();
    let _ = tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let logged = || String::from_utf8_lossy(&log.0.lock().unwrap()).into_owned();
    let tmp = tempfile::tempdir().unwrap();
    let clips = [
        ("H.264 (VideoToolbox)", support::h264_quarters(tmp.path())),
        ("VP9 (software)", support::vp9_quarters(tmp.path())),
    ];
    // clockwise turns of red, green / blue, yellow (top left, top right / bottom left, bottom right)
    let upright = |degrees: u32| match degrees {
        0 => ["red", "green", "blue", "yellow"],
        90 => ["blue", "red", "yellow", "green"],
        180 => ["yellow", "blue", "green", "red"],
        _ => ["green", "yellow", "red", "blue"],
    };
    let mut ran = 0;
    for (what, clip) in clips {
        let Some(clip) = clip else {
            eprintln!("{what}: no encoder here; skipped");
            continue;
        };
        ran += 1;
        for degrees in [0, 90, 180, 270] {
            let path = support::rotated(&clip, degrees);
            let first_shot = || {
                let mut frames = lightair_host::media_source::FileFrames::open(path.to_str().unwrap())
                    .unwrap_or_else(|e| panic!("{what}, {degrees}°: the reader opens it ({e})"));
                frames.next_shot().unwrap_or_else(|e| panic!("{what}, {degrees}°: a first frame ({e})")).map(|f| f.1)
            };
            let started = Instant::now();
            let shot = match first_shot() {
                Some(shot) => shot,
                None => {
                    let waited = started.elapsed();
                    let (said, readable) = why_no_frame(&path);
                    let failure = format!(
                        "{what}, {degrees}°: no frame came out (after {waited:?}); {said}\nlogged:\n{}",
                        logged()
                    );
                    // a virtual machine's VideoToolbox now and then fails one decoder's key frame
                    // (status -19092, then -12909 for the frames after it) where the same file
                    // decodes whole straight after: no real Mac does, so that one case is told
                    // and tried once more; anything else fails
                    if !(readable && virtual_machine() == Some(true)) {
                        panic!("{failure}");
                    }
                    eprintln!("{failure}\non a virtual machine, and the reader decodes the file: tried once more");
                    match first_shot() {
                        Some(shot) => shot,
                        None => {
                            eprintln!("{what}, {degrees}°: no frame again: skipped on this virtual machine");
                            continue;
                        }
                    }
                }
            };
            let size = if degrees % 180 == 90 { (72, 128) } else { (128, 72) };
            assert_eq!(shot.size, size, "{what}, {degrees}°: the frame's size is its upright size");
            let rgba = shot.picture.rgba();
            assert_eq!(rgba.len(), (size.0 * size.1 * 4) as usize, "{what}, {degrees}°: pixels at that size");
            assert_eq!(
                support::quarter_names(&rgba, size),
                upright(degrees),
                "{what}, {degrees}°: the picture turned clockwise by what the file says"
            );
        }
    }
    assert!(ran > 0 || cfg!(not(target_os = "macos")), "at least one encoder made a clip");
}
