//! Pictures Lightair's media reader decodes (`lightair_media`), made into Lightair's own buffers
//! for a live media source: BGRA, premultiplied, turned upright, as every picture a runtime
//! publishes for the compositor is (`crate::frames`), so the source's keys and looks take them
//! like any other.
//!
//! - **macOS**: a hardware decoder's picture (an IOSurface in its own format: NV12, P010, BGRA
//!   with alpha…) is converted into a BGRA IOSurface of a pool on the GPU (VideoToolbox's pixel
//!   transfer), and turned there when the file stores a rotation. Nothing passes through memory.
//! - **Both**: a software decoder's picture (VP9, AV1, Motion JPEG; planar Y'CbCr at any depth,
//!   with or without alpha) is converted to BGRA in one pass over its planes (BT.601, BT.709 or
//!   BT.2020 matrix, limited or full range), then handed to the buffers' device.
//! - **Alpha** comes from the decoders straight (VP9 with alpha, HEVC with alpha, ProRes 4444)
//!   and is premultiplied here: the compositor takes provided pictures premultiplied, so edges are
//!   exact.

use lightair_media::Colour;
use lightair_media::decode::{CpuImage, PixelFormat, Pixels, VideoFrame};

use crate::buffers::Buffer;

/// How a track's pictures are shown: quarter turns clockwise, and whether they carry alpha.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Look {
    pub turns: u8,
    pub alpha: bool,
}

impl Look {
    pub(crate) fn of(track: &lightair_media::Track) -> Look {
        let v = track.video.as_ref();
        Look { turns: v.map_or(0, |v| ((v.rotation.degrees() / 90) % 4) as u8), alpha: v.is_some_and(|v| v.alpha) }
    }
}

/// A picture of `size` turned `turns` quarter turns: width and height swap for an odd number.
pub(crate) fn turned(size: (u32, u32), turns: u8) -> (u32, u32) {
    if turns % 2 == 1 { (size.1, size.0) } else { size }
}

// ---------------------------------------------------------------------------------------------
// Software decoders' pictures: planar Y'CbCr to BGRA

/// Fixed-point (14 fractional bits) Y'CbCr to R'G'B' for one matrix and range.
#[derive(Clone, Copy)]
struct Matrix {
    /// Luma's scale and offset (8-bit samples).
    y_mul: i32,
    y_off: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

const FRAC: i32 = 14;

impl Matrix {
    fn new(colour: Colour, size: (u32, u32)) -> Matrix {
        let c = colour.or_default_for(size.0, size.1);
        let (kr, kb) = match c.matrix {
            5 | 6 => (0.299, 0.114),
            7 => (0.212, 0.087),
            4 => (0.30, 0.11),
            9 | 10 => (0.2627, 0.0593),
            _ => (0.2126, 0.0722),
        };
        let kg = 1.0 - kr - kb;
        let (ys, cs) = if c.full_range { (1.0, 1.0) } else { (255.0 / 219.0, 255.0 / 224.0) };
        let one = (1 << FRAC) as f64;
        let q = |v: f64| (v * one).round() as i32;
        Matrix {
            y_mul: q(ys),
            y_off: if c.full_range { 0 } else { 16 },
            rv: q(2.0 * (1.0 - kr) * cs),
            gu: q(2.0 * kb * (1.0 - kb) / kg * cs),
            gv: q(2.0 * kr * (1.0 - kr) / kg * cs),
            bu: q(2.0 * (1.0 - kb) * cs),
        }
    }

    #[inline(always)]
    fn bgr(&self, y: u8, u: u8, v: u8) -> [u8; 3] {
        let y = (y as i32 - self.y_off) * self.y_mul + (1 << (FRAC - 1));
        let (u, v) = (u as i32 - 128, v as i32 - 128);
        let clamp = |x: i32| (x >> FRAC).clamp(0, 255) as u8;
        [clamp(y + self.bu * u), clamp(y - self.gu * u - self.gv * v), clamp(y + self.rv * v)]
    }
}

/// `c × a / 255`, rounded (exact for 8-bit values).
#[inline(always)]
fn premul(c: u8, a: u8) -> u8 {
    let t = c as u32 * a as u32 + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// Premultiplies BGRA rows in place (straight alpha in, premultiplied out).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn premultiply(data: &mut [u8], stride: usize, size: (u32, u32)) {
    let w = size.0 as usize * 4;
    for row in data.chunks_mut(stride).take(size.1 as usize) {
        let n = w.min(row.len());
        for px in row[..n].as_chunks_mut::<4>().0 {
            let a = px[3];
            if a != 255 {
                px[0] = premul(px[0], a);
                px[1] = premul(px[1], a);
                px[2] = premul(px[2], a);
            }
        }
    }
}

/// One plane's sample at (x, y), as 8 bits: `bytes` 1 (8-bit) or 2 (little-endian, the value in
/// the low `depth` bits, or the high bits when `high`).
#[derive(Clone, Copy)]
struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    bytes: usize,
    shift: u32,
}

impl<'a> Plane<'a> {
    fn new(p: &'a lightair_media::decode::Plane, depth: u8, high: bool) -> Plane<'a> {
        let bytes = if depth > 8 { 2 } else { 1 };
        let shift = if bytes == 1 {
            0
        } else if high {
            8
        } else {
            depth.saturating_sub(8) as u32
        };
        Plane { data: &p.data, stride: p.stride, bytes, shift }
    }

    #[inline(always)]
    fn row(&self, y: usize) -> &'a [u8] {
        let start = y * self.stride;
        self.data.get(start..(start + self.stride).min(self.data.len())).unwrap_or(&[])
    }

    #[inline(always)]
    fn at(row: &[u8], bytes: usize, shift: u32, i: usize) -> u8 {
        if bytes == 1 {
            row.get(i).copied().unwrap_or(0)
        } else {
            let lo = row.get(i * 2).copied().unwrap_or(0) as u16;
            let hi = row.get(i * 2 + 1).copied().unwrap_or(0) as u16;
            ((lo | hi << 8) >> shift).min(255) as u8
        }
    }
}

/// `image` (a software decoder's picture) as premultiplied BGRA into `out`, rows `stride` bytes
/// apart; `false` for a layout this doesn't convert.
pub(crate) fn cpu_to_bgra(image: &CpuImage, colour: Colour, out: &mut [u8], stride: usize) -> bool {
    let (w, h) = (image.width as usize, image.height as usize);
    if out.len() < stride * h.saturating_sub(1) + w * 4 || stride < w * 4 {
        return false;
    }
    let m = Matrix::new(colour, (image.width, image.height));
    let p = &image.planes;
    match image.format {
        PixelFormat::Bgra8 | PixelFormat::Rgba8 => {
            let Some(src) = p.first() else { return false };
            let swap = image.format == PixelFormat::Rgba8;
            for y in 0..h {
                let from = &src.data[(y * src.stride).min(src.data.len())..];
                let to = &mut out[y * stride..y * stride + w * 4];
                for (o, i) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                    *o = if swap { [i[2], i[1], i[0], i[3]] } else { *i };
                }
            }
            true
        }
        // two planes: Y, then CbCr interleaved
        PixelFormat::Nv12 | PixelFormat::P010 | PixelFormat::P210 => {
            let (Some(yp), Some(cp)) = (p.first(), p.get(1)) else { return false };
            let (depth, high, sy) = match image.format {
                PixelFormat::Nv12 => (8, false, 1),
                PixelFormat::P010 => (10, true, 1),
                _ => (10, true, 0),
            };
            let (yp, cp) = (Plane::new(yp, depth, high), Plane::new(cp, depth, high));
            for y in 0..h {
                let (yr, cr) = (yp.row(y), cp.row(y >> sy));
                let to = &mut out[y * stride..y * stride + w * 4];
                for (x, o) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let c = (x >> 1) * 2;
                    let bgr = m.bgr(
                        Plane::at(yr, yp.bytes, yp.shift, x),
                        Plane::at(cr, cp.bytes, cp.shift, c),
                        Plane::at(cr, cp.bytes, cp.shift, c + 1),
                    );
                    *o = [bgr[0], bgr[1], bgr[2], 255];
                }
            }
            true
        }
        // three or four planes
        PixelFormat::Yuv { depth, .. } | PixelFormat::YuvaPlanar { depth, .. } | PixelFormat::Yuva444 { depth }
            if p.len() >= 3 =>
        {
            let (sx, sy) = chroma_shift_of(image.format);
            let (sx, sy) = (sx as usize, sy as usize);
            let planes: Vec<Plane> = p.iter().map(|pl| Plane::new(pl, depth, false)).collect();
            let alpha = planes.get(3).copied().filter(|_| !matches!(image.format, PixelFormat::Yuv { .. }));
            let (yp, up, vp) = (planes[0], planes[1], planes[2]);
            for y in 0..h {
                let (yr, ur, vr) = (yp.row(y), up.row(y >> sy), vp.row(y >> sy));
                let ar = alpha.map(|a| a.row(y));
                let to = &mut out[y * stride..y * stride + w * 4];
                for (x, o) in to.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let cx = x >> sx;
                    let bgr = m.bgr(
                        Plane::at(yr, yp.bytes, yp.shift, x),
                        Plane::at(ur, up.bytes, up.shift, cx),
                        Plane::at(vr, vp.bytes, vp.shift, cx),
                    );
                    match (ar, alpha) {
                        (Some(ar), Some(ap)) => {
                            let a = Plane::at(ar, ap.bytes, ap.shift, x);
                            *o = [premul(bgr[0], a), premul(bgr[1], a), premul(bgr[2], a), a];
                        }
                        _ => *o = [bgr[0], bgr[1], bgr[2], 255],
                    }
                }
            }
            true
        }
        _ => false,
    }
}

fn chroma_shift_of(format: PixelFormat) -> (u8, u8) {
    match format {
        PixelFormat::Yuv { chroma_shift, .. } | PixelFormat::YuvaPlanar { chroma_shift, .. } => chroma_shift,
        _ => (0, 0),
    }
}

/// BGRA `src` (`size`, rows `stride` apart) turned `turns` quarter turns clockwise into `dst`
/// (the turned size, rows packed).
#[cfg(windows)]
fn turn_bgra(src: &[u8], stride: usize, size: (u32, u32), turns: u8, dst: &mut Vec<u8>) {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (tw, _) = turned(size, turns);
    let tw = tw as usize;
    dst.clear();
    dst.resize(w * h * 4, 0);
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match turns % 4 {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (y, w - 1 - x),
                _ => (x, y),
            };
            let s = y * stride + x * 4;
            let d = (ny * tw + nx) * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// macOS: into BGRA IOSurfaces of a pool

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::NonNull;

    use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
        CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
        CVPixelBufferPool, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
        kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
    };
    use objc2_video_toolbox::{
        VTPixelRotationSession, VTPixelTransferSession, VTSessionSetProperty, kVTPixelRotationPropertyKey_Rotation,
        kVTRotation_180, kVTRotation_CCW90, kVTRotation_CW90,
    };

    use super::Buffer;

    /// BGRA IOSurface-backed pixel buffers of one size: a buffer comes back to the pool once
    /// nothing holds it (the compositor lets go of it when the GPU is done).
    pub(super) struct Pool {
        pool: CFRetained<CVPixelBufferPool>,
        pub size: (u32, u32),
    }

    // SAFETY: CoreVideo's pools are thread-safe and reference counted.
    unsafe impl Send for Pool {}

    impl Pool {
        pub fn new(size: (u32, u32)) -> Option<Pool> {
            let empty: CFRetained<CFDictionary<CFString, CFType>> = CFDictionary::from_slices(&[], &[]);
            let (w, h) = (CFNumber::new_i32(size.0 as i32), CFNumber::new_i32(size.1 as i32));
            let format = CFNumber::new_i32(kCVPixelFormatType_32BGRA as i32);
            // SAFETY: CoreVideo's constant keys, read only.
            let keys: [&CFString; 5] = unsafe {
                [
                    kCVPixelBufferPixelFormatTypeKey,
                    kCVPixelBufferWidthKey,
                    kCVPixelBufferHeightKey,
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                ]
            };
            let values: [&CFType; 5] =
                [format.as_ref(), w.as_ref(), h.as_ref(), empty.as_ref(), CFBoolean::new(true).as_ref()];
            let attrs = CFDictionary::from_slices(&keys, &values);
            let mut out: *mut CVPixelBufferPool = std::ptr::null_mut();
            // SAFETY: `out` is a valid place for the new pool; the attributes outlive the call.
            let rc = unsafe { CVPixelBufferPool::create(None, None, Some(attrs.as_opaque()), NonNull::from(&mut out)) };
            let pool = NonNull::new(out).filter(|_| rc == 0)?;
            // SAFETY: the pool was just made, its one reference ours.
            Some(Pool { pool: unsafe { CFRetained::from_raw(pool) }, size })
        }

        /// A buffer nobody else holds (made when none is free).
        pub fn take(&self) -> Option<Buffer> {
            let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
            // SAFETY: `out` is a valid place for the buffer, one reference to which is ours.
            let rc = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut out)) };
            let b = NonNull::new(out).filter(|_| rc == 0)?;
            let b = unsafe { CFRetained::from_raw(b) };
            // a recycled buffer: nothing made from its last picture and kept on it may stay
            b.remove_all_attachments();
            Some(b)
        }
    }

    /// Writes into `buffer`'s pixels (locked meanwhile): `write(bytes, stride)`.
    pub(super) fn with_pixels(buffer: &CVPixelBuffer, write: impl FnOnce(&mut [u8], usize) -> bool) -> bool {
        // SAFETY: the buffer is locked while its bytes are written, unlocked after
        unsafe {
            if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags(0)) != 0 {
                return false;
            }
            let base = CVPixelBufferGetBaseAddress(buffer) as *mut u8;
            let stride = CVPixelBufferGetBytesPerRow(buffer);
            let len = CVPixelBufferGetDataSize(buffer).max(stride * CVPixelBufferGetHeight(buffer));
            let done = !base.is_null() && write(std::slice::from_raw_parts_mut(base, len), stride);
            CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags(0));
            done
        }
    }

    pub(super) fn size_of(buffer: &CVPixelBuffer) -> (u32, u32) {
        (CVPixelBufferGetWidth(buffer) as u32, CVPixelBufferGetHeight(buffer) as u32)
    }

    /// VideoToolbox's pixel transfer: any decoder format to BGRA, on the GPU.
    pub(super) struct Transfer(CFRetained<VTPixelTransferSession>);

    unsafe impl Send for Transfer {}

    impl Transfer {
        pub fn new() -> Option<Transfer> {
            let mut out: *mut VTPixelTransferSession = std::ptr::null_mut();
            // SAFETY: `out` is a valid place for the new session.
            let rc = unsafe { VTPixelTransferSession::create(None, NonNull::from(&mut out)) };
            let s = NonNull::new(out).filter(|_| rc == 0);
            if s.is_none() {
                tracing::error!(rc, "media: VTPixelTransferSessionCreate failed");
            }
            // SAFETY: just made, its one reference ours.
            Some(Transfer(unsafe { CFRetained::from_raw(s?) }))
        }

        pub fn run(&self, from: &CVPixelBuffer, to: &CVPixelBuffer) -> bool {
            // SAFETY: both are live pixel buffers of the same size.
            unsafe { self.0.transfer_image(from, to) == 0 }
        }
    }

    impl Drop for Transfer {
        fn drop(&mut self) {
            // SAFETY: the session is ours and isn't used again.
            unsafe { self.0.invalidate() };
        }
    }

    /// VideoToolbox's rotation of BGRA pictures by quarter turns, on the GPU.
    pub(super) struct Turn {
        session: CFRetained<VTPixelRotationSession>,
        set: u8,
    }

    unsafe impl Send for Turn {}

    impl Turn {
        pub fn new() -> Option<Turn> {
            let mut out: *mut VTPixelRotationSession = std::ptr::null_mut();
            // SAFETY: `out` is a valid place for the new session.
            let rc = unsafe { VTPixelRotationSession::create(None, NonNull::from(&mut out)) };
            let s = NonNull::new(out).filter(|_| rc == 0);
            if s.is_none() {
                tracing::error!(rc, "media: VTPixelRotationSessionCreate failed");
            }
            // SAFETY: just made, its one reference ours.
            Some(Turn { session: unsafe { CFRetained::from_raw(s?) }, set: 0 })
        }

        /// `from` turned `turns` quarter turns clockwise into `to` (the turned size).
        pub fn run(&mut self, from: &CVPixelBuffer, to: &CVPixelBuffer, turns: u8) -> bool {
            if self.set != turns {
                // SAFETY: VideoToolbox's constant keys and values, read only.
                let value = unsafe {
                    match turns {
                        1 => kVTRotation_CW90,
                        2 => kVTRotation_180,
                        _ => kVTRotation_CCW90,
                    }
                };
                // SAFETY: the rotation key takes one of the rotation constants.
                let rc = unsafe {
                    VTSessionSetProperty(&self.session, kVTPixelRotationPropertyKey_Rotation, Some(value.as_ref()))
                };
                if rc != 0 {
                    return false;
                }
                self.set = turns;
            }
            // SAFETY: both are live BGRA pixel buffers, `to` the turned size.
            unsafe { self.session.rotate_image(from, to) == 0 }
        }
    }

    impl Drop for Turn {
        fn drop(&mut self) {
            // SAFETY: the session is ours and isn't used again.
            unsafe { self.session.invalidate() };
        }
    }
}

/// Turns one stream's decoded pictures into Lightair buffers (one per stream: it keeps its
/// pools and sessions).
pub(crate) struct Pictures {
    #[cfg(target_os = "macos")]
    transfer: Option<mac::Transfer>,
    #[cfg(target_os = "macos")]
    turn: Option<mac::Turn>,
    /// Pictures as stored, and turned upright.
    #[cfg(target_os = "macos")]
    stored: Option<mac::Pool>,
    #[cfg(target_os = "macos")]
    upright: Option<mac::Pool>,
    #[cfg(windows)]
    copier: crate::buffers::Copier,
    #[cfg(windows)]
    scratch: Vec<u8>,
    #[cfg(windows)]
    turned: Vec<u8>,
    said: bool,
}

impl Pictures {
    pub(crate) fn new() -> Pictures {
        Pictures {
            #[cfg(target_os = "macos")]
            transfer: None,
            #[cfg(target_os = "macos")]
            turn: None,
            #[cfg(target_os = "macos")]
            stored: None,
            #[cfg(target_os = "macos")]
            upright: None,
            #[cfg(windows)]
            copier: crate::buffers::Copier::new(),
            #[cfg(windows)]
            scratch: Vec::new(),
            #[cfg(windows)]
            turned: Vec::new(),
            said: false,
        }
    }

    /// `frame` as a Lightair buffer: BGRA, premultiplied, upright (`look`); `None` when it
    /// can't be made (said once in the log).
    pub(crate) fn buffer(&mut self, frame: &VideoFrame, look: Look) -> Option<Buffer> {
        let made = self.make(frame, look);
        if made.is_none() && !self.said {
            self.said = true;
            tracing::warn!(?look, "media: a decoded picture couldn't be made into a buffer");
        }
        made
    }

    #[cfg(target_os = "macos")]
    fn make(&mut self, frame: &VideoFrame, look: Look) -> Option<Buffer> {
        let image = &frame.image;
        let stored = (image.width, image.height);
        let pool = |slot: &mut Option<mac::Pool>, size: (u32, u32)| -> Option<Buffer> {
            if slot.as_ref().is_none_or(|p| p.size != size) {
                *slot = mac::Pool::new(size);
            }
            slot.as_ref()?.take()
        };
        // as stored, in BGRA
        let first = match &image.pixels {
            Pixels::PixelBuffer(b) => {
                let size = mac::size_of(b.buffer());
                let to = pool(&mut self.stored, size)?;
                if self.transfer.is_none() {
                    self.transfer = mac::Transfer::new();
                }
                if !self.transfer.as_ref()?.run(b.buffer(), &to) {
                    return None;
                }
                if look.alpha {
                    mac::with_pixels(&to, |bytes, stride| {
                        premultiply(bytes, stride, size);
                        true
                    });
                }
                to
            }
            Pixels::Cpu(cpu) => {
                let to = pool(&mut self.stored, stored)?;
                let colour = image.colour;
                if !mac::with_pixels(&to, |bytes, stride| cpu_to_bgra(cpu, colour, bytes, stride)) {
                    return None;
                }
                to
            }
        };
        if look.turns.is_multiple_of(4) {
            return Some(first);
        }
        // turned upright into a buffer of the turned size
        let size = turned(mac::size_of(&first), look.turns);
        let to = pool(&mut self.upright, size)?;
        if self.turn.is_none() {
            self.turn = mac::Turn::new();
        }
        self.turn.as_mut()?.run(&first, &to, look.turns).then_some(to)
    }

    #[cfg(windows)]
    fn make(&mut self, frame: &VideoFrame, look: Look) -> Option<Buffer> {
        let image = &frame.image;
        let Pixels::Cpu(cpu) = &image.pixels else {
            // (asked for in memory on Windows: see `media_source::video_options`)
            return None;
        };
        let size = (image.width, image.height);
        let stride = size.0 as usize * 4;
        self.scratch.resize(stride * size.1 as usize, 0);
        if !cpu_to_bgra(cpu, image.colour, &mut self.scratch, stride) {
            return None;
        }
        if look.turns.is_multiple_of(4) {
            return self.copier.from_memory(&self.scratch, stride, size);
        }
        turn_bgra(&self.scratch, stride, size, look.turns, &mut self.turned);
        let t = turned(size, look.turns);
        self.copier.from_memory(&self.turned, t.0 as usize * 4, t)
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn make(&mut self, _frame: &VideoFrame, _look: Look) -> Option<Buffer> {
        None
    }
}
