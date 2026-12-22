//! The camera and microphones while the bar is open: what's connected, the camera's picture for the
//! bubble, and how loud each microphone is. Opening a device can take a second, so each is opened
//! on a thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use gpui_kit::RenderImage;
use lightair_host::quick_picture::{Captured, Taken};

use super::kept::Device;

/// The devices connected now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Connected {
    pub cameras: Vec<Device>,
    pub mics: Vec<Device>,
    /// The system's own microphone, by its id.
    pub default_mic: Option<String>,
}

impl Connected {
    /// Asks the system: slow, for a thread. Asks for no permission.
    pub fn look() -> Connected {
        let mics = lightair_host::devices::input_devices();
        Connected {
            cameras: lightair_capture::camera::cameras()
                .into_iter()
                .map(|c| Device { id: c.id, name: c.name })
                .collect(),
            default_mic: mics.iter().find(|m| m.default).map(|m| m.id.clone()),
            mics: mics.into_iter().map(|m| Device { id: m.id, name: m.name }).collect(),
        }
    }
}

/// The camera's capture for the bubble. The recording is given its pictures too, so the camera is
/// opened once.
pub struct Eye {
    pub device: String,
    captured: Option<Captured>,
    /// Pictures a second.
    pub rate: u32,
}

impl Eye {
    pub fn new(device: String, captured: Captured, rate: u32) -> Eye {
        Eye { device, captured: Some(captured), rate }
    }

    /// Opens a camera: slow, for a thread.
    pub fn open(device: &str) -> Result<Eye, String> {
        let (captured, rate) =
            lightair_host::quick_picture::camera(device, Some(1080), 30.0).map_err(|e| e.to_string())?;
        Ok(Eye::new(device.to_string(), captured, (rate.round() as u32).clamp(1, 60)))
    }

    pub fn hub(&self) -> Option<Arc<lightair_host::quick_picture::Hub>> {
        self.captured.as_ref().map(|c| c.hub.clone())
    }

    pub fn latest(&self) -> Option<Taken> {
        self.captured.as_ref()?.hub.latest()
    }
}

impl Drop for Eye {
    fn drop(&mut self) {
        // (letting a camera go waits for its session to stop)
        if let Some(c) = self.captured.take() {
            std::thread::spawn(move || drop(c));
        }
    }
}

/// The middle square of a camera's picture as an image `side` pixels across, as in a mirror.
pub fn square(taken: &Taken, side: u32) -> Option<Arc<RenderImage>> {
    let side = side.max(1) as usize;
    let mut out = vec![0u8; side * side * 4];
    with_pixels(taken, side as u32, |px, stride, (w, h)| {
        let from = w.min(h);
        let (left, top) = ((w - from) / 2, (h - from) / 2);
        let step = from as f32 / side as f32;
        // each pixel is the mean of up to 4 × 4 under it
        let n = (step.ceil() as usize).clamp(1, 4);
        for y in 0..side {
            for x in 0..side {
                let (fx, fy) = ((side - 1 - x) as f32 * step, y as f32 * step);
                let mut sum = [0u32; 3];
                for j in 0..n {
                    let sy = top + ((fy + (j as f32 + 0.5) * step / n as f32) as usize).min(from - 1);
                    for i in 0..n {
                        let sx = left + ((fx + (i as f32 + 0.5) * step / n as f32) as usize).min(from - 1);
                        let at = sy * stride + sx * 4;
                        for (s, p) in sum.iter_mut().zip(&px[at..at + 3]) {
                            *s += *p as u32;
                        }
                    }
                }
                let to = (y * side + x) * 4;
                for (o, s) in out[to..to + 3].iter_mut().zip(sum) {
                    *o = (s / (n * n) as u32) as u8;
                }
                out[to + 3] = 255;
            }
        }
    })?;
    image(out, side as u32, side as u32)
}

/// BGRA pixels as an image.
pub fn image(bgra: Vec<u8>, w: u32, h: u32) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(w, h, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

/// Runs `f` with a captured picture's BGRA rows, how many bytes a row takes, and its size.
#[cfg(target_os = "macos")]
fn with_pixels(taken: &Taken, _: u32, f: impl FnOnce(&[u8], usize, (usize, usize))) -> Option<()> {
    use std::ffi::c_void;
    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
        fn CVPixelBufferGetBaseAddress(buffer: *mut c_void) -> *const u8;
        fn CVPixelBufferGetBytesPerRow(buffer: *mut c_void) -> usize;
        fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
        fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
    }
    const READ_ONLY: u64 = 1;
    let buffer = std::ptr::from_ref(&*taken.buffer).cast_mut().cast::<c_void>();
    // SAFETY: the picture is held by `taken`, and its rows are read only while it's locked
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, READ_ONLY) != 0 {
            return None;
        }
        let (base, stride) = (CVPixelBufferGetBaseAddress(buffer), CVPixelBufferGetBytesPerRow(buffer));
        let size = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
        let whole = !base.is_null() && size.0 > 0 && size.1 > 0 && stride >= size.0 * 4;
        if whole {
            f(std::slice::from_raw_parts(base, stride * size.1), stride, size);
        }
        CVPixelBufferUnlockBaseAddress(buffer, READ_ONLY);
        whole.then_some(())
    }
}

#[cfg(windows)]
fn with_pixels(taken: &Taken, side: u32, f: impl FnOnce(&[u8], usize, (usize, usize))) -> Option<()> {
    use std::cell::RefCell;
    thread_local! {
        static SMALL: RefCell<lightair_host::buffers_small::Shrinker> = RefCell::default();
    }
    // (scaled by the graphics card to twice what's shown, its shape kept)
    let short = taken.size.0.min(taken.size.1).max(1);
    let k = (side as f32 * 2.0 / short as f32).min(1.0);
    let to = (((taken.size.0 as f32 * k) as u32).max(1), ((taken.size.1 as f32 * k) as u32).max(1));
    let px = SMALL.with_borrow_mut(|s| s.read(&taken.buffer, to))?;
    f(&px, to.0 as usize * 4, (to.0 as usize, to.1 as usize));
    Some(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn with_pixels(_: &Taken, _: u32, _: impl FnOnce(&[u8], usize, (usize, usize))) -> Option<()> {
    None
}

/// Listens to one microphone for its level, until it's dropped.
pub struct Ear {
    pub device: String,
    peak: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    shown: u8,
    /// Made up: it stays as loud.
    made: bool,
}

/// How loud each bar is lit from (a sample's height).
const BARS: [f32; 5] = [0.004, 0.015, 0.05, 0.16, 0.45];

impl Ear {
    pub fn open(device: String) -> Ear {
        let (peak, stop) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
        let (id, into, end) = (device.clone(), peak.clone(), stop.clone());
        // (a stream lives on the thread that opened it, and opening can take a while)
        let _ = std::thread::Builder::new().name("lightair-quick-level".into()).spawn(move || {
            let stream = match listen(&id, into) {
                Ok(s) => s,
                Err(e) => return tracing::info!(%e, "quick record: a microphone's level"),
            };
            while !end.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
            }
            drop(stream);
        });
        Ear { device, peak, stop, shown: 0, made: false }
    }

    /// A made-up one, as loud as it's told.
    #[cfg(feature = "test-hooks")]
    pub fn made(device: String, bars: u8) -> Ear {
        Ear { device, peak: Arc::default(), stop: Arc::default(), shown: bars.min(5), made: true }
    }

    /// The bars lit now (0 to 5), falling one at a time.
    pub fn bars(&self) -> u8 {
        self.shown
    }

    /// Looks at what's been heard since the last time; whether the bars changed.
    pub fn look(&mut self) -> bool {
        if self.made {
            return false;
        }
        let peak = f32::from_bits(self.peak.swap(0, Ordering::AcqRel));
        let now = BARS.iter().filter(|b| peak >= **b).count() as u8;
        let next = now.max(self.shown.saturating_sub(1));
        std::mem::replace(&mut self.shown, next) != next
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn listen(id: &str, peak: Arc<AtomicU32>) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let device = lightair_host::devices::find_input(id).ok_or("it isn't connected")?;
    let config = device.default_input_config().map_err(|e| e.to_string())?.config();
    let stream = device
        .build_input_stream(
            config,
            move |data: &[f32], _| {
                let loudest = data.iter().fold(0f32, |m, s| m.max(s.abs()));
                let was = f32::from_bits(peak.load(Ordering::Relaxed));
                peak.store(loudest.max(was).to_bits(), Ordering::Release);
            },
            |e| tracing::info!(%e, "quick record: a microphone's level"),
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Whether listening to a microphone nobody chose is harmless. A Bluetooth headset plays worse
/// while its microphone is open, so its level is shown only once it's chosen.
pub fn quiet_to_open(id: &str) -> bool {
    // (a Bluetooth device's id starts with its address on macOS, 00-11-22-33-44-55)
    let address = id.len() >= 17
        && id.as_bytes()[..17].iter().enumerate().all(|(i, b)| match i % 3 {
            2 => matches!(b, b'-' | b':'),
            _ => b.is_ascii_hexdigit(),
        });
    !address && !id.to_ascii_lowercase().contains("bth")
}
