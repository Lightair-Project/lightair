//! A video file with a rotation stored in it (a phone's portrait clip) is read upright: the
//! frames of Lightair's own reader (H.264 decoded by VideoToolbox, VP9 in software; clips made
//! in the test, the rotation stored in the track header as a phone does) come out at the turned
//! size with the picture the right way round. macOS only.
#![cfg(target_os = "macos")]

mod support;

/// The frames of Lightair's reader (a stinger's, `FileFrames`) come out turned upright, from the
/// hardware decoder's pictures and from the software decoder's alike.
#[test]
fn reader_frames_of_a_rotated_file_come_upright() {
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
            let mut frames = lightair_host::media_source::FileFrames::open(path.to_str().unwrap())
                .unwrap_or_else(|e| panic!("{what}, {degrees}°: the reader opens it ({e})"));
            let (_, shot) = frames.next_shot().unwrap().expect("a first frame");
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
