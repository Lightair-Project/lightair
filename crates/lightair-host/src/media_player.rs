//! A stinger's frames through AVFoundation (macOS): the fallback behind Lightair's own reader
//! (`crate::media_source::FileFrames`) for a stinger file the reader can't read, until FFmpeg's
//! removal (FFmpeg-freedom plan, phase 6) settles what's left of it. Media sources, playlists,
//! the soundboard and the Library's player all play through Lightair's reader now
//! (`crate::ffmpeg_media`).
//!
//! AVFoundation reads the file (`AVAssetReader`): video as BGRA IOSurface-backed pixel buffers
//! (VideoToolbox decodes and converts on the GPU), keeping the file's alpha. A file with a
//! rotation stored in it (a quarter, half or three quarters turn clockwise in its track's
//! transform) has each frame turned upright on the GPU.

use std::ffi::{CStr, CString, c_void};
use std::ptr::NonNull;

use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use objc2_video_toolbox::{
    VTPixelRotationSession, VTSessionSetProperty, kVTPixelRotationPropertyKey_Rotation, kVTRotation_180,
    kVTRotation_CCW90, kVTRotation_CW90,
};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{Encode, Encoding, RefEncode, msg_send};

// ------------------------------------------------------------------ Apple frameworks

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
// SAFETY: CMTime's Objective-C encoding ({?=qiIq}).
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

impl CMTime {
    const VALID: u32 = 1;
    fn ns(&self) -> Option<i64> {
        (self.flags & Self::VALID != 0 && self.flags & 0x1C == 0 && self.timescale > 0)
            .then(|| (self.value as i128 * 1_000_000_000 / self.timescale as i128) as i64)
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGAffineTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}
// SAFETY: CGAffineTransform's Objective-C encoding.
unsafe impl Encode for CGAffineTransform {
    const ENCODING: Encoding = Encoding::Struct("CGAffineTransform", &[f64::ENCODING; 6]);
}

/// A `CMSampleBufferRef`'s target.
#[repr(C)]
struct OpaqueSampleBuffer {
    _p: [u8; 0],
}
// SAFETY: CMSampleBufferRef's Objective-C encoding (^{opaqueCMSampleBuffer=}).
unsafe impl RefEncode for OpaqueSampleBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: *const AnyObject;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: *const AnyObject;
    static kCVPixelBufferIOSurfacePropertiesKey: *const AnyObject;
    static kCVPixelBufferMetalCompatibilityKey: *const AnyObject;
    static kCVPixelBufferWidthKey: *const AnyObject;
    static kCVPixelBufferHeightKey: *const AnyObject;
    fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
    fn CVPixelBufferPoolCreate(
        allocator: *const c_void,
        pool_attributes: *const c_void,
        buffer_attributes: *const c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferPoolCreatePixelBuffer(allocator: *const c_void, pool: *mut c_void, out: *mut *mut c_void) -> i32;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetImageBuffer(buffer: *mut OpaqueSampleBuffer) -> *mut c_void;
    fn CMSampleBufferGetPresentationTimeStamp(buffer: *mut OpaqueSampleBuffer) -> CMTime;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// `AVAssetReaderStatus`.
const READER_READING: isize = 1;

fn class(name: &CStr) -> &'static AnyClass {
    AnyClass::get(name).unwrap_or_else(|| panic!("{name:?} (AVFoundation) is missing"))
}

/// An autoreleased object, kept.
unsafe fn keep(object: *mut AnyObject) -> Option<Retained<AnyObject>> {
    unsafe { Retained::retain(object) }
}

unsafe fn number_u32(v: u32) -> *mut AnyObject {
    unsafe { msg_send![class(c"NSNumber"), numberWithUnsignedInt: v] }
}

unsafe fn number_bool(v: bool) -> *mut AnyObject {
    unsafe { msg_send![class(c"NSNumber"), numberWithBool: v] }
}

unsafe fn dictionary(pairs: &[(*const AnyObject, *const AnyObject)]) -> *mut AnyObject {
    unsafe {
        let d: *mut AnyObject = msg_send![class(c"NSMutableDictionary"), dictionary];
        for &(k, v) in pairs {
            let _: () = msg_send![d, setObject: v, forKey: k];
        }
        d
    }
}

// ------------------------------------------------------------------ frames

/// A decoder's frame (a retained `CVPixelBuffer` in its own format and pool), before it's
/// converted into a slot.
struct Decoded {
    buffer: *mut c_void,
    at: i64,
}

impl Drop for Decoded {
    fn drop(&mut self) {
        unsafe { CFRelease(self.buffer) };
    }
}

/// A picture `size` turned `rotation` degrees: width and height swap for a quarter turn.
fn turned(size: (u32, u32), rotation: u32) -> (u32, u32) {
    if rotation % 180 == 90 { (size.1, size.0) } else { size }
}

/// Turns BGRA pictures upright by quarter turns clockwise (VideoToolbox, on the GPU), for a
/// file with a rotation stored in it.
struct Turn {
    session: CFRetained<VTPixelRotationSession>,
    /// The rotation the session is set to (degrees clockwise; 0 before it's set).
    set: u32,
}

impl Turn {
    fn new() -> Option<Turn> {
        let mut session: *mut VTPixelRotationSession = std::ptr::null_mut();
        // SAFETY: `session` is a valid place for the new session.
        let rc = unsafe { VTPixelRotationSession::create(None, NonNull::from(&mut session)) };
        let Some(session) = NonNull::new(session).filter(|_| rc == 0) else {
            tracing::error!(rc, "media: VTPixelRotationSessionCreate failed");
            return None;
        };
        // SAFETY: the session was just made, its one reference ours.
        Some(Turn { session: unsafe { CFRetained::from_raw(session) }, set: 0 })
    }

    /// `source` turned `rotation` degrees clockwise (90, 180 or 270) into `destination`, a BGRA
    /// pixel buffer of the turned size; whether it was.
    fn turn(&mut self, source: *mut c_void, destination: *mut c_void, rotation: u32) -> bool {
        if self.set != rotation {
            // SAFETY: VideoToolbox's constant keys and values, read only.
            let value = unsafe {
                match rotation {
                    90 => kVTRotation_CW90,
                    180 => kVTRotation_180,
                    _ => kVTRotation_CCW90,
                }
            };
            // SAFETY: the rotation key takes one of the rotation constants.
            let rc = unsafe {
                VTSessionSetProperty(&self.session, kVTPixelRotationPropertyKey_Rotation, Some(value.as_ref()))
            };
            if rc != 0 {
                tracing::error!(rc, rotation, "media: can't set the rotation to turn pictures upright");
                return false;
            }
            self.set = rotation;
        }
        let (Some(source), Some(destination)) =
            (NonNull::new(source.cast::<CVPixelBuffer>()), NonNull::new(destination.cast::<CVPixelBuffer>()))
        else {
            return false;
        };
        // SAFETY: both are live pixel buffers, the destination the source's size turned.
        unsafe { self.session.rotate_image(source.as_ref(), destination.as_ref()) == 0 }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        // SAFETY: the session is ours and isn't used again.
        unsafe { self.session.invalidate() };
    }
}

/// A pool of BGRA IOSurface-backed pixel buffers Metal can use, one size: it hands out only
/// buffers nobody holds.
struct Pool {
    pool: *mut c_void,
    size: (u32, u32),
}

impl Pool {
    fn new(size: (u32, u32)) -> Option<Pool> {
        let mut pool: *mut c_void = std::ptr::null_mut();
        let rc = autoreleasepool(|_| unsafe {
            let attrs = dictionary(&[
                (kCVPixelBufferPixelFormatTypeKey, number_u32(BGRA)),
                (kCVPixelBufferWidthKey, number_u32(size.0)),
                (kCVPixelBufferHeightKey, number_u32(size.1)),
                (kCVPixelBufferIOSurfacePropertiesKey, dictionary(&[])),
                (kCVPixelBufferMetalCompatibilityKey, number_bool(true)),
            ]);
            CVPixelBufferPoolCreate(std::ptr::null(), std::ptr::null(), attrs as *const c_void, &mut pool)
        });
        if rc != 0 || pool.is_null() {
            tracing::error!(rc, ?size, "media: no pool of picture buffers");
            return None;
        }
        Some(Pool { pool, size })
    }

    /// A buffer of the pool (+1, released by the caller).
    fn buffer(&self) -> Option<*mut c_void> {
        let mut out: *mut c_void = std::ptr::null_mut();
        let rc = unsafe { CVPixelBufferPoolCreatePixelBuffer(std::ptr::null(), self.pool, &mut out) };
        (rc == 0 && !out.is_null()).then_some(out)
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { CFRelease(self.pool) };
    }
}

// ------------------------------------------------------------------ reading

/// A file opened by AVFoundation and its first video track.
struct Asset {
    asset: Retained<AnyObject>,
    video: Option<Retained<AnyObject>>,
}

fn first_track(asset: &AnyObject, kind: *const AnyObject) -> Option<Retained<AnyObject>> {
    unsafe {
        let tracks: *mut AnyObject = msg_send![asset, tracksWithMediaType: kind];
        if tracks.is_null() {
            return None;
        }
        let first: *mut AnyObject = msg_send![tracks, firstObject];
        keep(first)
    }
}

fn open_asset(path: &str) -> Option<Asset> {
    let c_path = CString::new(path).ok()?;
    unsafe {
        let string: *mut AnyObject = msg_send![class(c"NSString"), stringWithUTF8String: c_path.as_ptr()];
        let url: *mut AnyObject = msg_send![class(c"NSURL"), fileURLWithPath: string];
        let asset: *mut AnyObject =
            msg_send![class(c"AVURLAsset"), URLAssetWithURL: url, options: std::ptr::null_mut::<AnyObject>()];
        let asset = keep(asset)?;
        let video = first_track(&asset, AVMediaTypeVideo);
        video.is_some().then_some(Asset { asset, video })
    }
}

/// The next sample of `output` (+1, released by the caller), or `None` at the end.
fn next_sample(output: &AnyObject) -> Option<*mut OpaqueSampleBuffer> {
    let sample: *mut OpaqueSampleBuffer = unsafe { msg_send![output, copyNextSampleBuffer] };
    (!sample.is_null()).then_some(sample)
}

fn read_video(output: &AnyObject, offset: i64) -> Option<Option<Decoded>> {
    autoreleasepool(|_| {
        let sample = next_sample(output)?;
        let frame = unsafe {
            let at = CMSampleBufferGetPresentationTimeStamp(sample).ns();
            let image = CMSampleBufferGetImageBuffer(sample);
            if !image.is_null() {
                CFRetain(image);
            }
            CFRelease(sample as *const c_void);
            (!image.is_null())
                .then_some(Decoded { buffer: image, at: at.unwrap_or(0) + offset })
                .filter(|_| at.is_some())
        };
        Some(frame)
    })
}

/// The rotation a video track is shown with (its transform's): degrees clockwise, to the
/// nearest quarter turn.
fn rotation_of(track: &AnyObject) -> u32 {
    let m: CGAffineTransform = unsafe { msg_send![track, preferredTransform] };
    let degrees = (m.b.atan2(m.a).to_degrees().round() as i32).rem_euclid(360) as u32;
    (degrees + 45) / 90 % 4 * 90
}

// ------------------------------------------------------------------ a file's frames, for the compositor

/// A video file's frames in time order, as the decoder writes them: BGRA IOSurface-backed pixel
/// buffers that keep the file's alpha (ProRes 4444, HEVC with alpha), with no conversion; a file
/// with a rotation has each frame turned upright (VideoToolbox, on the GPU) into a buffer of a
/// pool. Lightair's own compositor plays stinger videos with it. Made and read on one thread.
pub struct Frames {
    _asset: Retained<AnyObject>,
    reader: Retained<AnyObject>,
    output: Retained<AnyObject>,
    /// The file's rotation (degrees clockwise), what turns its frames upright (made the first
    /// time one is turned; `Some(None)` if it couldn't be), and the turned frames' pool.
    rotation: u32,
    turn: Option<Option<Turn>>,
    pool: Option<Pool>,
    /// The file's length.
    pub duration_ms: u32,
}

impl Frames {
    /// The video of the file at `path`, from its start; `None` when AVFoundation can't read it
    /// (a container or codec it doesn't know, or no video).
    pub fn open(path: &str) -> Option<Frames> {
        autoreleasepool(|_| unsafe {
            let asset = open_asset(path)?;
            let track = asset.video.clone()?;
            let duration: CMTime = msg_send![&*asset.asset, duration];
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let reader: *mut AnyObject =
                msg_send![class(c"AVAssetReader"), assetReaderWithAsset: &*asset.asset, error: &mut error];
            let reader = keep(reader)?;
            let settings = dictionary(&[
                (kCVPixelBufferPixelFormatTypeKey, number_u32(BGRA)),
                (kCVPixelBufferIOSurfacePropertiesKey, dictionary(&[])),
                (kCVPixelBufferMetalCompatibilityKey, number_bool(true)),
            ]);
            let output: *mut AnyObject = msg_send![
                class(c"AVAssetReaderTrackOutput"),
                assetReaderTrackOutputWithTrack: &*track,
                outputSettings: settings
            ];
            let output = keep(output)?;
            let _: () = msg_send![&*output, setAlwaysCopiesSampleData: false];
            let ok: bool = msg_send![&*reader, canAddOutput: &*output];
            if !ok {
                return None;
            }
            let _: () = msg_send![&*reader, addOutput: &*output];
            let started: bool = msg_send![&*reader, startReading];
            if !started {
                return None;
            }
            let duration_ms = (duration.ns().unwrap_or(0).max(0) / 1_000_000).min(u32::MAX as i64) as u32;
            let rotation = rotation_of(&track);
            Some(Frames { _asset: asset.asset, reader, output, rotation, turn: None, pool: None, duration_ms })
        })
    }

    /// The next frame and its time (ms from the file's start); `None` at the end.
    pub fn next_frame(&mut self) -> Option<(u32, lightair_render::texture::PixelBuffer)> {
        loop {
            let decoded = read_video(&self.output, 0)?;
            let Some(decoded) = decoded else { continue };
            let at = (decoded.at.max(0) / 1_000_000).min(u32::MAX as i64) as u32;
            // turned upright into a buffer of the pool (as stored if it can't be)
            let raw = match self.upright(&decoded) {
                Some(upright) => upright,
                None => {
                    // the decoder's reference is handed to the pixel buffer, which releases it
                    std::mem::ManuallyDrop::new(decoded).buffer
                }
            };
            // SAFETY: `raw` is a retained `CVPixelBufferRef` whose reference is given up here.
            if let Some(buffer) = unsafe { lightair_render::texture::PixelBuffer::from_raw(raw) } {
                return Some((at, buffer));
            }
        }
    }

    /// `frame` turned upright into a buffer of the pool (+1, released by the caller); `None` for
    /// a file with no rotation, or when it can't be turned.
    fn upright(&mut self, frame: &Decoded) -> Option<*mut c_void> {
        if self.rotation == 0 {
            return None;
        }
        let stored =
            unsafe { (CVPixelBufferGetWidth(frame.buffer) as u32, CVPixelBufferGetHeight(frame.buffer) as u32) };
        let size = turned(stored, self.rotation);
        if self.pool.as_ref().is_none_or(|p| p.size != size) {
            self.pool = Pool::new(size);
        }
        let turn = self.turn.get_or_insert_with(Turn::new).as_mut()?;
        let out = self.pool.as_ref()?.buffer()?;
        if turn.turn(frame.buffer, out, self.rotation) {
            Some(out)
        } else {
            unsafe { CFRelease(out) };
            None
        }
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        unsafe {
            let status: isize = msg_send![&*self.reader, status];
            if status == READER_READING {
                let _: () = msg_send![&*self.reader, cancelReading];
            }
        }
    }
}
