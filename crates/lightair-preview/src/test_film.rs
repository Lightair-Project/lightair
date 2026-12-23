//! Test copies only (the `test-hooks` feature: the shipped app is built without it): a film made
//! here in place of a screen or a camera, for checks that must never show the person's own.
//!
//! A screen whose `display`, or a camera whose `device`, is `test:<x>,<y>,<width>x<height>` plays
//! one: a made-up display with that frame (points; its picture has as many pixels), a grid with a
//! number to each cell, and the frame's number drawn as bits along the top. A captured pointer (a
//! capture that keeps the system's) is a magenta square. The pointer and clicks on such a display
//! come from `lightair_platform::input::scripted`.
//!
//! `LIGHTAIR_TEST_UNEVEN=<ms>`: its pictures come late, each by another time up to that (a screen that
//! delivers unevenly).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use lightair_platform::input;
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};

/// The bits of the frame's number, and a bit's side (pixels).
const BITS: u32 = 20;
const BIT: u32 = 24;
/// A cell of the grid (pixels).
const CELL: u32 = 120;

/// A film playing; it stops when it's dropped.
pub(crate) struct Film {
    pub(crate) size: (u32, u32),
    fps: Arc<AtomicU32>,
    cursor: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Film {
    /// Plays the film of the made-up display `id` into `out` (`None`: not one's id).
    pub(crate) fn start(
        id: &str,
        camera: bool,
        fps: u32,
        cursor: bool,
        mut out: impl FnMut(CFRetained<CVPixelBuffer>) + Send + 'static,
    ) -> Option<Film> {
        let frame = input::scripted::display(id)?;
        let size = (frame.2 as u32 & !1, frame.3 as u32 & !1);
        let film = Film {
            size,
            fps: Arc::new(AtomicU32::new(fps.max(1))),
            cursor: Arc::new(AtomicBool::new(cursor)),
            stop: Default::default(),
        };
        let (fps, cursor, stop) = (film.fps.clone(), film.cursor.clone(), film.stop.clone());
        std::thread::Builder::new()
            .name("lightair-test-film".into())
            .spawn(move || {
                // (as steady as a display: a plain thread's sleep ends up to a frame late, and the canvas,
                // which follows the screen it shows, then loses pictures a real one wouldn't cost it)
                let period = Duration::from_secs_f64(1.0 / fps.load(Ordering::Relaxed) as f64);
                lightair_platform::realtime::promote_audio_thread(period);
                let uneven =
                    std::env::var("LIGHTAIR_TEST_UNEVEN").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                let still = still(size, camera);
                let began = Instant::now();
                let mut n = 0u64;
                while !stop.load(Ordering::Acquire) {
                    let fps = fps.load(Ordering::Relaxed) as f64;
                    n = n.max((began.elapsed().as_secs_f64() * fps) as u64) + 1;
                    let pointer = cursor.load(Ordering::Relaxed).then(|| {
                        let (x, y) = input::pointer();
                        (x - frame.0, y - frame.1)
                    });
                    if let Some(buffer) = draw(&still, size, n, pointer) {
                        out(buffer);
                    }
                    let next = Duration::from_secs_f64(n as f64 / fps);
                    let late = Duration::from_micros(n.wrapping_mul(7919) % 1000 * uneven);
                    std::thread::sleep((next + late).saturating_sub(began.elapsed()));
                }
            })
            .ok()?;
        Some(film)
    }

    /// Plays at `fps` from now on, with or without the captured pointer.
    pub(crate) fn change(&self, fps: u32, cursor: bool) {
        self.fps.store(fps.max(1), Ordering::Relaxed);
        self.cursor.store(cursor, Ordering::Relaxed);
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// What every frame has: the grid, each cell its own shade, and its number as dots.
fn still((w, h): (u32, u32), camera: bool) -> Vec<u8> {
    let face = face();
    let mut px = vec![255u8; (w * h * 4) as usize];
    let mut fill = |x0: u32, y0: u32, x1: u32, y1: u32, c: [u8; 3]| {
        for y in y0..y1.min(h) {
            for x in x0..x1.min(w) {
                let i = ((y * w + x) * 4) as usize;
                px[i..i + 3].copy_from_slice(&[c[2], c[1], c[0]]);
            }
        }
    };
    let across = w.div_ceil(CELL);
    for cy in 0..h.div_ceil(CELL) {
        for cx in 0..across {
            let (x, y, n) = (cx * CELL, cy * CELL, cy * across + cx);
            let (r, g) = ((40 + cx * 200 / across.max(1)) as u8, (40 + cy * 180 / h.div_ceil(CELL).max(1)) as u8);
            fill(x, y, x + CELL, y + CELL, if camera { [230, g, r] } else { [r, g, 150] });
            fill(x, y, x + CELL, y + 2, [255, 255, 255]);
            fill(x, y, x + 2, y + CELL, [255, 255, 255]);
            for bit in 0..8 {
                let on = n >> bit & 1 == 1;
                let (bx, by) = (x + 24 + bit % 4 * 18, y + 50 + bit / 4 * 18);
                fill(bx, by, bx + 12, by + 12, if on { [255, 255, 255] } else { [20, 20, 20] });
            }
        }
    }
    if let Some(face) = face.filter(|_| !camera) {
        let (fw, fh) = face.dimensions();
        for (x, y, p) in face.enumerate_pixels().filter(|(x, y, _)| x + FACE_AT.0 < w && y + FACE_AT.1 < h) {
            let i = (((y + FACE_AT.1) * w + x + FACE_AT.0) * 4) as usize;
            px[i..i + 3].copy_from_slice(&[p.0[2], p.0[1], p.0[0]]);
        }
        tracing::info!(fw, fh, "test film: a picture on it");
    }
    px
}

/// Where the picture named by `LIGHTAIR_TEST_FACE` goes on the screens' films.
const FACE_AT: (u32, u32) = (840, 360);

/// That picture (a face, to see it hidden).
fn face() -> Option<image::RgbaImage> {
    Some(image::open(std::env::var_os("LIGHTAIR_TEST_FACE")?).ok()?.to_rgba8())
}

/// Frame `n`: `still` with its number along the top, and the captured pointer.
fn draw(still: &[u8], (w, h): (u32, u32), n: u64, pointer: Option<(f32, f32)>) -> Option<CFRetained<CVPixelBuffer>> {
    let out = crate::mac::pixel_buffer(w, h, kCVPixelFormatType_32BGRA)?;
    // SAFETY: the buffer was made here and isn't shared yet; its rows are written while it's
    // locked, each within its own stride.
    unsafe {
        if CVPixelBufferLockBaseAddress(&out, CVPixelBufferLockFlags(0)) != 0 {
            return None;
        }
        let base = CVPixelBufferGetBaseAddress(&out).cast::<u8>();
        let stride = CVPixelBufferGetBytesPerRow(&out);
        let row = (w * 4) as usize;
        for y in 0..h as usize {
            std::ptr::copy_nonoverlapping(still.as_ptr().add(y * row), base.add(y * stride), row);
        }
        let fill = |x0: i32, y0: i32, side: i32, c: [u8; 4]| {
            for y in y0.max(0)..(y0 + side).min(h as i32) {
                for x in x0.max(0)..(x0 + side).min(w as i32) {
                    std::ptr::copy_nonoverlapping(c.as_ptr(), base.add(y as usize * stride + x as usize * 4), 4);
                }
            }
        };
        for bit in 0..BITS {
            let on = n >> bit & 1 == 1;
            fill((bit * BIT) as i32, 0, BIT as i32, if on { [255, 255, 255, 255] } else { [0, 0, 0, 255] });
        }
        if let Some((x, y)) = pointer {
            fill(x as i32 - 10, y as i32 - 10, 20, [255, 0, 255, 255]);
        }
        CVPixelBufferUnlockBaseAddress(&out, CVPixelBufferLockFlags(0));
    }
    Some(out)
}
