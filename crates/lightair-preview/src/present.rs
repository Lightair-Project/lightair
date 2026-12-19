//! A preview's frames presented in a Core Animation Metal layer (`CAMetalLayer`), not set as a
//! plain layer's contents (macOS).
//!
//! Setting a layer's contents goes through a Core Animation transaction and the window server's
//! compositing. A frame presented in a Metal layer goes straight to the window server, and in
//! a window full screen the display shows it about 10 ms after it's presented, against about
//! 20 ms for a layer's contents (measured; `Presenter::of` says how). So the virtual camera's
//! window, used as a monitor, shows each frame sooner. Each frame is one GPU copy, from the
//! compositor's buffer into the layer's.
//!
//! Presenting runs on a thread of the layer's own, which takes only the newest frame: waiting
//! for the layer's next buffer (a window hidden or on another space) never holds up the
//! compositor's hand-over to the outputs.
//!
//! With `LIGHTAIR_LATENCY` set, every few seconds the log says when frames reached the display:
//! from the capture taking the picture (a frame drawn from a new captured picture) and from the
//! present.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_foundation::CGSize;
use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetIOSurface, CVPixelBufferGetWidth};
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLDrawable, MTLPixelFormat, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use parking_lot::{Condvar, Mutex};

use crate::mac::Frame;

/// Textures kept for the compositor's buffers (its ring holds at most a dozen).
const TEXTURES: usize = 16;

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;

/// A frame waiting to be presented: the newest only.
struct Mailbox {
    frame: Option<(Frame, Option<i64>)>,
    closed: bool,
}

struct Inbox {
    mailbox: Mutex<Mailbox>,
    bell: Condvar,
}

// SAFETY: CoreVideo's buffers are reference counted thread-safely, and a finished frame isn't
// written while it's handed over.
unsafe impl Send for Inbox {}
unsafe impl Sync for Inbox {}

/// Presents frames in a Metal layer; its thread ends when this is dropped.
pub(crate) struct Presenter {
    inbox: Arc<Inbox>,
}

impl Presenter {
    /// A presenter for `layer`, when it's a `CAMetalLayer`.
    ///
    /// # Safety
    /// `layer` is a live Objective-C object.
    pub(crate) unsafe fn of(layer: *mut c_void) -> Option<Presenter> {
        // SAFETY: the caller's
        let object = unsafe { &*(layer as *const AnyObject) };
        let layer: Retained<CAMetalLayer> = object.downcast_ref::<CAMetalLayer>()?.retain();
        let device = MTLCreateSystemDefaultDevice()?;
        let queue = device.newCommandQueue()?;
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // (a copy's destination, not only drawn into)
        layer.setFramebufferOnly(false);
        layer.setOpaque(true);
        // each frame shown as soon as it's presented, not at the display's next refresh, with
        // no more than one waiting: full screen, it's on the display about 10 ms after it's
        // presented, where with the sync and three buffers it was 20 ms (measured with a
        // capture card at 1080p60 on a 120 Hz display, 20 December 2026). Full screen a frame
        // can show partly over the last (tearing), as a game's own unsynced frames do
        layer.setDisplaySyncEnabled(false);
        layer.setMaximumDrawableCount(2);
        set_srgb(&layer);
        let inbox =
            Arc::new(Inbox { mailbox: Mutex::new(Mailbox { frame: None, closed: false }), bell: Condvar::new() });
        let theirs = inbox.clone();
        let mut worker = Worker { layer, device, queue, textures: Vec::new(), size: (0, 0) };
        // SAFETY: Metal's and Core Animation's objects may be used from any thread; only this
        // thread uses them from here on.
        let worker = unsafe { Sendable::new(move || worker.run(&theirs)) };
        std::thread::Builder::new()
            .name("lightair-present".into())
            .spawn(move || {
                let mut worker = worker;
                (worker.0)()
            })
            .map_err(|e| tracing::error!(%e, "preview: no thread to present frames"))
            .ok()?;
        Some(Presenter { inbox })
    }

    /// Presents `frame` (BGRA, finished on the GPU) as soon as the layer takes one, in place of
    /// any frame still waiting; `taken_ns`: when the capture took the picture it shows.
    pub(crate) fn present(&self, frame: &Frame, taken_ns: Option<i64>) {
        let mut m = self.inbox.mailbox.lock();
        m.frame = Some((frame.clone(), taken_ns));
        drop(m);
        self.inbox.bell.notify_one();
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        self.inbox.mailbox.lock().closed = true;
        self.inbox.bell.notify_one();
    }
}

/// A closure moved to the presenting thread.
struct Sendable<F>(F);

impl<F> Sendable<F> {
    /// # Safety
    /// What `f` holds is used by one thread at a time.
    unsafe fn new(f: F) -> Self {
        Sendable(f)
    }
}

// SAFETY: see `Sendable::new`
unsafe impl<F> Send for Sendable<F> {}

struct Worker {
    layer: Retained<CAMetalLayer>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    /// The compositor's buffers as textures, by their IOSurface's address and size.
    textures: Vec<(usize, (usize, usize), Texture)>,
    size: (usize, usize),
}

impl Worker {
    fn run(&mut self, inbox: &Inbox) {
        loop {
            let (frame, taken) = {
                let mut m = inbox.mailbox.lock();
                while m.frame.is_none() && !m.closed {
                    inbox.bell.wait(&mut m);
                }
                if m.closed {
                    return;
                }
                let Some(next) = m.frame.take() else { continue };
                next
            };
            objc2::rc::autoreleasepool(|_| self.show(&frame, taken));
        }
    }

    fn show(&mut self, frame: &Frame, taken: Option<i64>) {
        let size = (CVPixelBufferGetWidth(frame), CVPixelBufferGetHeight(frame));
        let Some(source) = self.texture(frame, size) else { return };
        if self.size != size {
            self.size = size;
            self.layer.setDrawableSize(CGSize { width: size.0 as f64, height: size.1 as f64 });
        }
        let Some(drawable) = self.layer.nextDrawable() else { return };
        let target = drawable.texture();
        if target.width() != size.0 || target.height() != size.1 {
            // (the layer's buffers were made before its size changed)
            return;
        }
        let Some(commands) = self.queue.commandBuffer() else { return };
        let Some(blit) = commands.blitCommandEncoder() else { return };
        // SAFETY: two BGRA8Unorm 2D textures of the same size
        unsafe { blit.copyFromTexture_toTexture(&source, &target) };
        blit.endEncoding();
        let presented: &ProtocolObject<dyn MTLDrawable> = ProtocolObject::from_ref(&*drawable);
        if *ON {
            let at = lightair_host::clock::now_ns() as i64;
            let block = RcBlock::new(move |d: NonNull<ProtocolObject<dyn MTLDrawable>>| {
                // SAFETY: Metal hands the drawable for the length of the call
                let shown = unsafe { d.as_ref() }.presentedTime();
                if shown > 0.0 {
                    displayed((shown * 1e9) as i64, at, taken);
                }
            });
            // SAFETY: the block lives as long as Metal holds it (it's copied)
            unsafe { presented.addPresentedHandler(RcBlock::as_ptr(&block)) };
        }
        commands.presentDrawable(presented);
        commands.commit();
    }

    /// The compositor's buffer as a texture (made once per buffer).
    fn texture(&mut self, frame: &Frame, size: (usize, usize)) -> Option<Texture> {
        let surface = CVPixelBufferGetIOSurface(Some(frame))?;
        let key = objc2_core_foundation::CFRetained::as_ptr(&surface).as_ptr() as usize;
        if let Some(i) = self.textures.iter().position(|(k, s, _)| *k == key && *s == size) {
            let t = self.textures.remove(i);
            let texture = t.2.clone();
            self.textures.push(t);
            return Some(texture);
        }
        // SAFETY: a plain 2D BGRA descriptor
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                size.0,
                size.1,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::ShaderRead);
        let texture = self.device.newTextureWithDescriptor_iosurface_plane(&desc, &surface, 0)?;
        if self.textures.len() >= TEXTURES {
            self.textures.remove(0);
        }
        self.textures.push((key, size, texture.clone()));
        Some(texture)
    }
}

/// The layer's colours as sRGB (the compositor's).
fn set_srgb(layer: &CAMetalLayer) {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        static kCGColorSpaceSRGB: *const c_void;
        fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
    }
    #[link(name = "objc")]
    unsafe extern "C" {
        fn sel_registerName(name: *const std::ffi::c_char) -> *mut c_void;
        fn objc_msgSend();
    }
    // SAFETY: a colour space made and released here; the layer retains what it's given.
    unsafe {
        let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if space.is_null() {
            return;
        }
        let send: unsafe extern "C" fn(*const CAMetalLayer, *mut c_void, *mut c_void) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(layer, sel_registerName(c"setColorspace:".as_ptr()), space);
        CGColorSpaceRelease(space);
    }
}

// ---------------------------------------------------------------- the latency log

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("LIGHTAIR_LATENCY").is_some());

#[derive(Default)]
struct Sums {
    frames: u32,
    present: f64,
    captured: u32,
    capture: f64,
    worst: f64,
}

static SUMS: LazyLock<Mutex<(Instant, Sums)>> = LazyLock::new(|| Mutex::new((Instant::now(), Sums::default())));

/// A frame presented at `presented` (ns) reached the display at `shown`.
fn displayed(shown: i64, presented: i64, taken: Option<i64>) {
    let ms = |a: i64, b: i64| (b - a) as f64 / 1e6;
    let mut g = SUMS.lock();
    let s = &mut g.1;
    s.frames += 1;
    s.present += ms(presented, shown);
    if let Some(t) = taken {
        let total = ms(t, shown);
        s.captured += 1;
        s.capture += total;
        s.worst = s.worst.max(total);
    }
    if g.0.elapsed() >= Duration::from_secs(5) {
        say(&g.1);
        *g = (Instant::now(), Sums::default());
    }
}

fn say(s: &Sums) {
    if s.frames == 0 {
        return;
    }
    {
        tracing::info!(
            frames = s.frames,
            present_to_display_ms = format!("{:.1}", s.present / s.frames.max(1) as f64),
            capture_to_display_ms = format!("{:.1}", s.capture / s.captured.max(1) as f64),
            worst_ms = format!("{:.1}", s.worst),
            "latency: frames on the display (mean)"
        );
    }
}
