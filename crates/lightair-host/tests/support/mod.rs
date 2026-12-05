//! Media files the host tests make for themselves: VP9 clips whose frames carry their own
//! number, with a sine for sound, and clips of four coloured quarters (H.264 from VideoToolbox,
//! VP9 in software) with a rotation stored in them as a phone does. Written by Lightair's own
//! recorder; nothing here runs FFmpeg.

#![allow(dead_code)]
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lightair_encode::encoder::{EncodedVideo, VideoOutput, VideoSettings};
use lightair_encode::software::vp9;
use lightair_encode::{
    AudioFormat, Container, Packet, Pcm, Recorder, RecorderOptions, TrackFormat, TrackSpec, VideoCodec,
};

pub const W: u32 = 64;
pub const H: u32 = 48;
pub const FPS: i64 = 30;
pub const RATE: u32 = 48_000;

/// Frame `i`'s luma: its number in binary as eight dark or light blocks along the top, grey below.
fn numbered(i: usize, w: usize, h: usize) -> Vec<u8> {
    let mut y = vec![110u8; w * h];
    for row in 0..16 {
        for x in 0..64 {
            y[row * w + x] = if i >> (x / 8) & 1 == 1 { 200 } else { 40 };
        }
    }
    y
}

/// Which frame a picture of a clip made here is: its number, read off the blocks.
pub fn number_of(rgba: &[u8], width: u32) -> usize {
    (0..8).map(|b| usize::from(rgba[(8 * width as usize + 8 * b + 4) * 4 + 1] > 120) << b).sum()
}

fn vp9_encoder(w: u32, h: u32, out: &Arc<Mutex<Vec<EncodedVideo>>>) -> Option<vp9::Encoder> {
    let settings = VideoSettings::streaming(VideoCodec::Vp9, w, h, FPS as u32, 3000);
    let options = vp9::Options { cpu_used: 5, threads: 1, tile_columns: 0, lag_in_frames: 0, pass: Default::default() };
    let out = out.clone();
    let sink = Box::new(move |o| {
        if let VideoOutput::Packet(p) = o {
            out.lock().unwrap().push(p);
        }
    });
    let enc = vp9::Encoder::new(settings, options, sink, None);
    if enc.is_err() {
        eprintln!("no VP9 encoder in this build; skipping");
    }
    enc.ok()
}

/// A VP9 clip of `frames` numbered pictures at 30 fps and, with `sound`, a stereo 440 Hz sine
/// (16-bit PCM at 48 kHz) as long as the pictures, in MP4. `None` without a VP9 encoder.
pub fn numbered_clip(dir: &Path, name: &str, frames: usize, sound: bool) -> Option<PathBuf> {
    clip(dir, name, frames, sound, false)
}

/// [`numbered_clip`] with the movie's index ahead of the pictures (a file that cut short still
/// has it).
pub fn numbered_clip_fast_start(dir: &Path, name: &str, frames: usize) -> Option<PathBuf> {
    clip(dir, name, frames, false, true)
}

fn clip(dir: &Path, name: &str, frames: usize, sound: bool, fast_start: bool) -> Option<PathBuf> {
    let got: Arc<Mutex<Vec<EncodedVideo>>> = Arc::default();
    let enc = vp9_encoder(W, H, &got)?;
    for i in 0..frames {
        let y = numbered(i, W as usize, H as usize);
        let c = vec![128u8; (W * H / 4) as usize];
        let frame = vp9::Frame::I420 { y: &y, u: &c, v: &c, y_stride: W as usize, uv_stride: (W / 2) as usize };
        enc.encode(frame, i as i64 * 1_000_000_000 / FPS, false).unwrap();
    }
    enc.finish().unwrap();
    let packets = got.lock().unwrap().clone();
    assert_eq!(packets.len(), frames, "a packet for each frame");
    let format = packets[0].format.clone().expect("the first picture carries the format");
    let mut specs = vec![TrackSpec::new(TrackFormat::Video((*format).clone()))];
    if sound {
        specs.push(TrackSpec::new(TrackFormat::Audio(AudioFormat::pcm(Pcm::S16, RATE, 2))));
    }
    let path = dir.join(name);
    let options = RecorderOptions { fast_start, ..RecorderOptions::default() };
    let mut rec = Recorder::create(&path, Container::Mp4, specs, options).unwrap();
    for p in &packets {
        rec.write(0, p.packet()).unwrap();
    }
    if sound {
        // 20 ms of sound a packet
        let step = (RATE / 50) as usize;
        let total = frames * RATE as usize / FPS as usize;
        let mut at = 0;
        while at < total {
            let n = step.min(total - at);
            let mut bytes = Vec::with_capacity(n * 4);
            for k in at..at + n {
                let s = ((k as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 12_000.0) as i16;
                bytes.extend_from_slice(&s.to_le_bytes());
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            rec.write(1, Packet::audio(&bytes, at as i64 * 1_000_000_000 / RATE as i64)).unwrap();
            at += n;
        }
    }
    rec.finish().unwrap();
    Some(path)
}

/// Where each quarter of a picture is: top left, top right, bottom left, bottom right.
pub const QUARTERS: [&str; 4] = ["red", "green", "blue", "yellow"];

/// BT.709 limited-range (Y, Cb, Cr) of red, green, blue and yellow.
const YUV: [(u8, u8, u8); 4] = [(63, 102, 240), (173, 42, 26), (32, 240, 118), (219, 16, 138)];

/// A VP9 clip (1 s) of four coloured quarters, 128 by 72. `None` without a VP9 encoder.
pub fn vp9_quarters(dir: &Path) -> Option<PathBuf> {
    let (w, h) = (128usize, 72usize);
    let got: Arc<Mutex<Vec<EncodedVideo>>> = Arc::default();
    let enc = vp9_encoder(w as u32, h as u32, &got)?;
    let (mut y, mut u, mut v) = (vec![0u8; w * h], vec![0u8; w * h / 4], vec![0u8; w * h / 4]);
    for row in 0..h {
        for x in 0..w {
            let q = usize::from(x >= w / 2) + 2 * usize::from(row >= h / 2);
            y[row * w + x] = YUV[q].0;
            if row % 2 == 0 && x % 2 == 0 {
                u[row / 2 * (w / 2) + x / 2] = YUV[q].1;
                v[row / 2 * (w / 2) + x / 2] = YUV[q].2;
            }
        }
    }
    for i in 0..10 {
        let frame = vp9::Frame::I420 { y: &y, u: &u, v: &v, y_stride: w, uv_stride: w / 2 };
        enc.encode(frame, i * 1_000_000_000 / FPS, false).unwrap();
    }
    enc.finish().unwrap();
    let packets = got.lock().unwrap().clone();
    let format = packets[0].format.clone().expect("the first picture carries the format");
    let path = dir.join("vp9-quarters.mp4");
    let mut rec = Recorder::create(
        &path,
        Container::Mp4,
        vec![TrackSpec::new(TrackFormat::Video((*format).clone()))],
        RecorderOptions::default(),
    )
    .unwrap();
    for p in &packets {
        rec.write(0, p.packet()).unwrap();
    }
    rec.finish().unwrap();
    Some(path)
}

/// An H.264 clip (VideoToolbox) of the same four quarters. `None` without an H.264 encoder.
pub fn h264_quarters(dir: &Path) -> Option<PathBuf> {
    use std::ptr::NonNull;

    use lightair_encode::apple::VideoEncoder;
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
    };

    let (w, h) = (128usize, 72usize);
    let got: Arc<Mutex<Vec<EncodedVideo>>> = Arc::default();
    let sink = got.clone();
    let mut settings = VideoSettings::recording(VideoCodec::H264, w as u32, h as u32, 30, 4000);
    settings.realtime = false;
    settings.allow_reordering = false;
    let enc = VideoEncoder::new(
        settings,
        Box::new(move |o| {
            if let VideoOutput::Packet(p) = o {
                sink.lock().unwrap().push(p);
            }
        }),
    )
    .ok()?;
    let pool = enc.pixel_buffer_pool()?;
    // red, green, blue, yellow as BGRA
    let bgra = [[0u8, 0, 255, 255], [0, 200, 0, 255], [255, 0, 0, 255], [0, 255, 255, 255]];
    for i in 0..10 {
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        let rc = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut out)) };
        assert_eq!(rc, 0, "a buffer from the pool");
        let buffer = unsafe { CFRetained::from_raw(NonNull::new(out).unwrap()) };
        unsafe { CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0)) };
        let base = CVPixelBufferGetBaseAddress(&buffer) as *mut u8;
        let (stride, rows) = (CVPixelBufferGetBytesPerRow(&buffer), CVPixelBufferGetHeight(&buffer));
        for row in 0..rows {
            for x in 0..w {
                let q = usize::from(x >= w / 2) + 2 * usize::from(row >= h / 2);
                unsafe { std::slice::from_raw_parts_mut(base.add(row * stride + x * 4), 4) }.copy_from_slice(&bgra[q]);
            }
        }
        unsafe { CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0)) };
        enc.encode(&buffer, i * 1_000_000_000 / FPS, i == 0).ok()?;
    }
    enc.flush();
    let packets = got.lock().unwrap().clone();
    if packets.len() != 10 {
        return None;
    }
    let format = packets[0].format.clone().expect("the first picture carries the format");
    let path = dir.join("h264-quarters.mp4");
    let mut rec = Recorder::create(
        &path,
        Container::Mp4,
        vec![TrackSpec::new(TrackFormat::Video((*format).clone()))],
        RecorderOptions::default(),
    )
    .unwrap();
    for p in &packets {
        rec.write(0, p.packet()).unwrap();
    }
    rec.finish().unwrap();
    Some(path)
}

/// A copy of the MP4 at `path` with `degrees` (clockwise, 0, 90, 180 or 270) of display
/// rotation stored in its track header's matrix, as a phone writes it.
pub fn rotated(path: &Path, degrees: u32) -> PathBuf {
    let mut bytes = std::fs::read(path).unwrap();
    let one = 0x0001_0000i32;
    let (a, b, c, d) = match degrees % 360 {
        0 => (one, 0, 0, one),
        90 => (0, one, -one, 0),
        180 => (-one, 0, 0, -one),
        _ => (0, -one, one, 0),
    };
    // every track header (the file keeps a copy of the movie's boxes ahead of its pictures too)
    let headers: Vec<usize> = (0..bytes.len() - 4).filter(|&k| &bytes[k..k + 4] == b"tkhd").collect();
    assert!(!headers.is_empty(), "a track header");
    for at in headers {
        let version = bytes[at + 4];
        // the matrix follows the version and flags, the times, track id, a reserved word, the
        // duration (4 or 8 bytes each), 8 reserved bytes, layer, group, volume and a reserved pair
        let matrix = at + 4 + if version == 1 { 4 + 8 + 8 + 4 + 4 + 8 + 8 + 8 } else { 4 + 4 + 4 + 4 + 4 + 4 + 8 + 8 };
        for (k, v) in [a, b, 0, c, d, 0].into_iter().enumerate() {
            bytes[matrix + 4 * k..matrix + 4 * k + 4].copy_from_slice(&v.to_be_bytes());
        }
    }
    let out = path.with_file_name(format!("rot{degrees}-{}", path.file_name().unwrap().to_str().unwrap()));
    std::fs::write(&out, bytes).unwrap();
    out
}

/// The colour name nearest the middle of each quarter of an RGBA picture.
pub fn quarter_names(rgba: &[u8], (w, h): (u32, u32)) -> [&'static str; 4] {
    let at = |fx: f32, fy: f32| {
        let (x, y) = ((w as f32 * fx) as usize, (h as f32 * fy) as usize);
        let i = (y * w as usize + x) * 4;
        let (r, g, b) = (rgba[i] as i32, rgba[i + 1] as i32, rgba[i + 2] as i32);
        // by which of red, green, blue are strong
        match (r > 140, g > 140, b > 140) {
            (true, false, false) => "red",
            (false, true, false) => "green",
            (false, false, true) => "blue",
            (true, true, false) => "yellow",
            _ => "other",
        }
    };
    [at(0.25, 0.25), at(0.75, 0.25), at(0.25, 0.75), at(0.75, 0.75)]
}
