//! macOS: a camera's or capture card's own 4:2:0 pictures (`420v`/`420f`, as AVFoundation hands
//! them over) made BGRA on the GPU, with the colour range and matrix the source's Capture
//! settings choose (Auto: what the picture's own buffer says). Keys, looks, the compositor and
//! Studio takes keep getting BGRA pictures, as from a capture asked for BGRA, but the range and
//! matrix are Lightair's to choose rather than AVFoundation's guess.
//!
//! Each picture's planes are read through Metal textures over its IOSurface (no copy), converted
//! by the renderer's shader (`lightair_render::convert`) into a BGRA IOSurface-backed buffer of
//! a pool of this capture's own, and the GPU is waited on (well under a millisecond for 1080p)
//! before the picture is handed on, so whatever reads it next, on the GPU or not, sees it whole.

use std::ptr::NonNull;
use std::time::Duration;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferPool,
    kCVImageBufferYCbCrMatrix_ITU_R_601_4, kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVImageBufferYCbCrMatrix_ITU_R_2020,
    kCVImageBufferYCbCrMatrix_SMPTE_240M_1995, kCVImageBufferYCbCrMatrixKey, kCVPixelBufferHeightKey,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVReturnSuccess,
};

use crate::capture::{Colour, Matrix};

/// How long the conversion's GPU work may take before the picture is dropped.
const GPU_WAIT: Duration = Duration::from_millis(100);

/// H.273 matrix code points.
const BT709: u8 = 1;
const BT601: u8 = 6;
const SMPTE240: u8 = 7;
const BT2020: u8 = 9;

/// What a picture said of itself, for the Inspector's "Auto · …".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub full_range: bool,
    /// H.273 matrix code (1 BT.709, 6 BT.601, 7 SMPTE 240M, 9 BT.2020).
    pub matrix: u8,
}

/// One capture's converter: its pool of BGRA pictures (one size at a time).
#[derive(Default)]
pub(crate) struct ToBgra {
    pool: Option<((u32, u32), CFRetained<CVPixelBufferPool>)>,
    /// Said once in the log when the GPU can't convert.
    failed: bool,
}

// CoreVideo's pools are thread-safe; the converter is used by one capture's queue at a time.
unsafe impl Send for ToBgra {}

impl ToBgra {
    /// `picture` (420v or 420f) as a new BGRA picture read with `colour`, and what it said of
    /// itself; `None` when it can't be converted (the picture is dropped).
    pub(crate) fn convert(
        &mut self,
        picture: CFRetained<CVPixelBuffer>,
        colour: Colour,
    ) -> Option<(CFRetained<CVPixelBuffer>, Seen)> {
        let size = (CVPixelBufferGetWidth(&picture) as u32, CVPixelBufferGetHeight(&picture) as u32);
        let seen = seen(&picture, size);
        let gpu = lightair_render::shared_gpu().ok()?;
        if self.pool.as_ref().is_none_or(|(s, _)| *s != size) {
            self.pool = pool(size).map(|p| (size, p));
        }
        let (_, pool) = self.pool.as_ref()?;
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        // SAFETY: `out` is a valid place for the new buffer
        let rc = unsafe { CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut out)) };
        if rc != kCVReturnSuccess || out.is_null() {
            return None;
        }
        // SAFETY: the pool gave one reference, ours
        let bgra = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out)) };
        let target = lightair_engine::gpu::apple::render_target(&gpu.device, &bgra)?;

        let raw = CFRetained::into_raw(picture);
        // SAFETY: the picture's reference is given up to the pixel buffer, which releases it
        let source = unsafe { lightair_render::texture::PixelBuffer::from_raw(raw.as_ptr().cast()) }?;
        let Some(planes) = source.planes(&gpu.device) else {
            self.say_failed("its planes couldn't be read");
            return None;
        };
        let mut spec = source.spec();
        spec.colour.full_range = colour.full_range.unwrap_or(seen.full_range);
        spec.colour.matrix = match colour.matrix {
            Some(Matrix::Bt709) => BT709,
            Some(Matrix::Bt601) => BT601,
            None => seen.matrix,
        };
        // a camera's picture is SDR in BT.709's primaries: shown as it is, no gamut change
        spec.colour.primaries = BT709;
        spec.colour.transfer = BT709;
        let converted = lightair_render::convert::convert(
            &gpu.device,
            &gpu.queue,
            &planes,
            &spec,
            wgpu::TextureFormat::Bgra8Unorm,
            Some(&target),
        );
        if converted.is_none() {
            self.say_failed("the conversion failed");
            return None;
        }
        // waited on (the work just submitted, not the compositor's), so the picture is whole
        // before anything reads it
        let done = gpu.queue.submit(std::iter::empty());
        let waited =
            gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(done), timeout: Some(GPU_WAIT) }).is_ok();
        drop(source);
        waited.then_some((bgra, seen))
    }

    fn say_failed(&mut self, why: &str) {
        if !self.failed {
            self.failed = true;
            tracing::warn!(why, "capture: a camera's 4:2:0 pictures can't be made BGRA on the GPU; not drawn");
        }
    }
}

/// What `picture` says of itself: its range (its format) and matrix (its attachment; by its size
/// when it has none: BT.709 from 720 lines up, BT.601 below).
fn seen(picture: &CVPixelBuffer, size: (u32, u32)) -> Seen {
    let full_range = CVPixelBufferGetPixelFormatType(picture) == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
    // SAFETY: a CoreVideo key; the mode isn't asked for
    let attached = unsafe { picture.attachment(kCVImageBufferYCbCrMatrixKey, std::ptr::null_mut()) };
    let matrix = attached
        .and_then(|v| v.downcast::<CFString>().ok())
        .and_then(|name| {
            // SAFETY: CoreVideo's constant values, read only
            let known: [(&CFString, u8); 4] = unsafe {
                [
                    (kCVImageBufferYCbCrMatrix_ITU_R_709_2, BT709),
                    (kCVImageBufferYCbCrMatrix_ITU_R_601_4, BT601),
                    (kCVImageBufferYCbCrMatrix_SMPTE_240M_1995, SMPTE240),
                    (kCVImageBufferYCbCrMatrix_ITU_R_2020, BT2020),
                ]
            };
            known.iter().find(|(k, _)| **k == *name).map(|(_, code)| *code)
        })
        .unwrap_or(if size.0 >= 1280 || size.1 >= 720 { BT709 } else { BT601 });
    Seen { full_range, matrix }
}

/// A pool of BGRA IOSurface-backed pictures Metal can draw into, `size` each.
fn pool(size: (u32, u32)) -> Option<CFRetained<CVPixelBufferPool>> {
    let empty: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(&[], &[]);
    let (format, w, h) = (
        CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32),
        CFNumber::new_i64(size.0 as i64),
        CFNumber::new_i64(size.1 as i64),
    );
    // SAFETY: CoreVideo's constant keys, read only
    let keys: [&CFString; 5] = unsafe {
        [
            kCVPixelBufferPixelFormatTypeKey,
            kCVPixelBufferWidthKey,
            kCVPixelBufferHeightKey,
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
        ]
    };
    let values: [&CFType; 5] = [format.as_ref(), w.as_ref(), h.as_ref(), empty.as_ref(), CFBoolean::new(true).as_ref()];
    let attrs = CFDictionary::from_slices(&keys, &values);
    let mut out: *mut CVPixelBufferPool = std::ptr::null_mut();
    // SAFETY: `out` is a valid place for the new pool; the attributes outlive the call
    let rc = unsafe { CVPixelBufferPool::create(None, None, Some(attrs.as_opaque()), NonNull::from(&mut out)) };
    if rc != kCVReturnSuccess || out.is_null() {
        tracing::warn!(rc, ?size, "capture: no pool for a camera's BGRA pictures");
        return None;
    }
    // SAFETY: the pool was just made, one reference ours
    Some(unsafe { CFRetained::from_raw(NonNull::new_unchecked(out)) })
}

/// Its matrix's name, for the Inspector.
pub(crate) fn matrix_name(code: u8) -> &'static str {
    match code {
        BT601 | 5 => "BT.601",
        SMPTE240 => "SMPTE 240M",
        BT2020 => "BT.2020",
        _ => "BT.709",
    }
}

/// A capture's deinterlacing: its GPU pass, what the newest picture said of its fields, and the
/// thread that shows a deinterlaced frame's second picture half a frame after the first.
#[derive(Default)]
pub(crate) struct FieldsOf {
    /// What the picture being made said of its fields.
    pub(crate) said: Option<lightair_host::deinterlace::Fields>,
    deinterlacer: lightair_host::deinterlace::Deinterlacer,
    /// The time between pictures (ns), as the last two said.
    interval_ns: i64,
    last_taken: Option<i64>,
    later: Option<std::sync::mpsc::Sender<(std::time::Instant, crate::capture::Captured)>>,
}

impl FieldsOf {
    /// `picture` (the newest, BGRA) made whole as `setting` says: the pictures to show, each
    /// with how many ns after the frame's own time.
    pub(crate) fn run(
        &mut self,
        source: lightair_model::Id,
        picture: CFRetained<CVPixelBuffer>,
        taken_ns: i64,
        setting: lightair_host::deinterlace::Setting,
    ) -> Vec<(i64, CFRetained<CVPixelBuffer>)> {
        let said = self.said.take();
        lightair_host::deinterlace::note_interlaced(source, said.map(|f| f.interlaced));
        if let Some(last) = self.last_taken.replace(taken_ns)
            && (4_000_000..100_000_000).contains(&(taken_ns - last))
        {
            self.interval_ns = taken_ns - last;
        }
        let height = CVPixelBufferGetHeight(&picture) as u32;
        let top_first = setting.order.top_first(said.and_then(|f| f.top_first), height);
        let interval = if self.interval_ns > 0 { self.interval_ns } else { 33_333_333 };
        self.deinterlacer
            .run(picture, setting, top_first)
            .into_iter()
            .map(|(part, b)| ((part * interval as f64) as i64, b))
            .collect()
    }

    /// `captured` shown `delay_ns` from now, by a thread of this capture's.
    pub(crate) fn later(
        &mut self,
        latest: &std::sync::Arc<crate::capture::Latest>,
        source: lightair_model::Id,
        delay_ns: i64,
        captured: crate::capture::Captured,
    ) {
        let due = std::time::Instant::now() + Duration::from_nanos(delay_ns.max(0) as u64);
        let tx = self.later.get_or_insert_with(|| {
            let (tx, rx) = std::sync::mpsc::channel::<(std::time::Instant, crate::capture::Captured)>();
            let latest = latest.clone();
            let _ = std::thread::Builder::new().name("lightair-capture-field".into()).spawn(move || {
                while let Ok((due, captured)) = rx.recv() {
                    let now = std::time::Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                    latest.route(source, captured);
                }
            });
            tx
        });
        if let Err(e) = tx.send((due, captured)) {
            // no thread: shown at once
            latest.route(source, e.0.1);
        }
    }
}
