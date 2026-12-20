//! Pictures Lightair's media reader decodes (`lightair_media`), made into Lightair's own buffers
//! for a live media source: BGRA, premultiplied, turned upright, as every picture a runtime
//! publishes for the compositor is (`crate::frames`), so the source's keys and looks take them
//! like any other.
//!
//! - **macOS**: every picture is converted on the GPU by the renderer's converter
//!   (`lightair_render::convert`, the shader that draws the Editor's clips) straight into a BGRA
//!   IOSurface of a pool: a hardware decoder's (an IOSurface in its own format: NV12, P010,
//!   4:4:4 with alpha, BGRA) read where it is, a software decoder's (VP9, VP9 with alpha, AV1,
//!   Motion JPEG: planar Y'CbCr at any depth) uploaded as it is. The track's matrix, range and
//!   rotation are applied there; with alpha, the picture goes through a float texture and is
//!   premultiplied by a second pass. Nothing is converted on the CPU.
//! - **Windows**: a hardware decoder's Direct3D 11 texture goes through the GPU's video
//!   processor into a buffer, as Media Foundation's and the phone camera's pictures do
//!   (`crate::phone_decode::texture_on_gpu`); a software decoder's picture is converted to BGRA
//!   in one pass over its planes, premultiplied, then handed to the buffers' device.

use lightair_media::Colour;
#[cfg(windows)]
use lightair_media::decode::{CpuImage, PixelFormat};
use lightair_media::decode::{Pixels, VideoFrame};

use crate::buffers::Buffer;

/// How a track's pictures are shown: quarter turns clockwise, mirrored, whether they carry
/// alpha, and the track's colour (for pictures that don't say theirs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Look {
    pub turns: u8,
    pub flip: bool,
    pub alpha: bool,
    pub colour: Colour,
}

impl Look {
    pub(crate) fn of(track: &lightair_media::Track) -> Look {
        let v = track.video.as_ref();
        Look {
            turns: v.map_or(0, |v| ((v.rotation.degrees() / 90) % 4) as u8),
            flip: v.is_some_and(|v| v.flip),
            alpha: v.is_some_and(|v| v.alpha),
            colour: v.map_or(Colour::UNSPECIFIED, |v| v.colour),
        }
    }
}

/// A picture of `size` turned `turns` quarter turns: width and height swap for an odd number.
#[cfg(windows)]
fn turned(size: (u32, u32), turns: u8) -> (u32, u32) {
    if turns % 2 == 1 { (size.1, size.0) } else { size }
}

// ---------------------------------------------------------------------------------------------
// Software decoders' pictures on Windows: planar Y'CbCr to BGRA

/// Fixed-point (14 fractional bits) Y'CbCr to R'G'B' for one matrix and range.
#[cfg(windows)]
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

#[cfg(windows)]
const FRAC: i32 = 14;

#[cfg(windows)]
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
#[cfg(windows)]
#[inline(always)]
fn premul(c: u8, a: u8) -> u8 {
    let t = c as u32 * a as u32 + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// One plane's sample at (x, y), as 8 bits: `bytes` 1 (8-bit) or 2 (little-endian, the value in
/// the low `depth` bits, or the high bits when `high`).
#[cfg(windows)]
#[derive(Clone, Copy)]
struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    bytes: usize,
    shift: u32,
}

#[cfg(windows)]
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
#[cfg(windows)]
fn cpu_to_bgra(image: &CpuImage, colour: Colour, out: &mut [u8], stride: usize) -> bool {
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

#[cfg(windows)]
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
// macOS: converted on the GPU into BGRA IOSurfaces of a pool

#[cfg(target_os = "macos")]
pub(crate) mod mac {
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetIOSurface, CVPixelBufferPool, kCVPixelBufferHeightKey,
        kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
        kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
    };
    use objc2_metal::{MTLDevice, MTLPixelFormat, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage};
    use objc2_video_toolbox::{
        VTPixelRotationSession, VTPixelTransferSession, VTSessionSetProperty, kVTPixelRotationPropertyKey_Rotation,
        kVTRotation_180, kVTRotation_CCW90, kVTRotation_CW90,
    };

    use super::Buffer;

    /// BGRA IOSurface-backed pixel buffers of one size: a buffer comes back to the pool once
    /// nothing holds it (the compositor lets go of it when the GPU is done).
    pub(crate) struct Pool {
        pool: CFRetained<CVPixelBufferPool>,
        pub size: (u32, u32),
    }

    // SAFETY: CoreVideo's pools are thread-safe and reference counted; the textures are only
    // used by the thread that owns the pool.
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

        /// A buffer nobody else holds (made when none is free), and a texture over it to draw
        /// into on `device`. The texture is let go once drawn: while a texture is over its
        /// IOSurface, the pool takes the buffer for in use and makes another.
        pub fn take_drawn(&self, device: &wgpu::Device) -> Option<(Buffer, wgpu::Texture)> {
            let b = self.take()?;
            let texture = target(device, &b, self.size)?;
            Some((b, texture))
        }

        /// A buffer nobody else holds (made when none is free).
        pub fn take(&self) -> Option<Buffer> {
            let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
            // SAFETY: `out` is a valid place for the buffer, one reference to which is ours.
            let rc = unsafe { CVPixelBufferPool::create_pixel_buffer(None, &self.pool, NonNull::from(&mut out)) };
            let b = NonNull::new(out).filter(|_| rc == 0)?;
            // SAFETY: just made (or recycled) for us, with one reference.
            let b = unsafe { CFRetained::from_raw(b) };
            // a recycled buffer: nothing made from its last picture and kept on it may stay
            b.remove_all_attachments();
            Some(b)
        }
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

    /// A Metal texture over `buffer`'s IOSurface (BGRA, `size`), as a wgpu texture the GPU draws
    /// into.
    fn target(device: &wgpu::Device, buffer: &CVPixelBuffer, size: (u32, u32)) -> Option<wgpu::Texture> {
        let (w, h) = size;
        let surface = CVPixelBufferGetIOSurface(Some(buffer))?;
        let raw: Retained<ProtocolObject<dyn MTLTexture>> = {
            // SAFETY: the device is the renderer's; its Metal device is only used to make the
            // texture
            let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
            // SAFETY: a plain 2D texture description
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    w as usize,
                    h as usize,
                    false,
                )
            };
            desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
            hal.raw_device().newTextureWithDescriptor_iosurface_plane(&desc, &surface, 0)?
        };
        // SAFETY: `raw` is a 2D BGRA texture of this size, one level, one layer
        let hal_texture = unsafe {
            wgpu::hal::metal::Device::texture_from_raw(
                raw,
                wgpu::TextureFormat::Bgra8Unorm,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent { width: w, height: h, depth: 1 },
                None,
            )
        };
        // SAFETY: the description matches the texture just made on this device
        Some(unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("lightair-media-picture"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
                wgpu::TextureUses::UNINITIALIZED,
            )
        })
    }

    /// Straight alpha to premultiplied: a float picture drawn into an 8-bit one, each colour
    /// multiplied by its alpha (alpha itself kept to the level).
    pub(super) struct Premultiply {
        layout: wgpu::BindGroupLayout,
        pipeline: wgpu::RenderPipeline,
    }

    const SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(src, vec2<i32>(p.xy), 0);
    let a = clamp(c.a, 0.0, 1.0);
    return vec4<f32>(clamp(c.rgb, vec3<f32>(0.0), vec3<f32>(1.0)) * a, a);
}
"#;

    impl Premultiply {
        pub fn new(device: &wgpu::Device) -> Premultiply {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lightair-media-premultiply"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("lightair-media-premultiply"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lightair-media-premultiply"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("lightair-media-premultiply"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Bgra8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            Premultiply { layout, pipeline }
        }

        /// `from` (straight alpha, float) premultiplied into `to` (BGRA, the same size).
        pub fn run(&self, device: &wgpu::Device, queue: &wgpu::Queue, from: &wgpu::Texture, to: &wgpu::Texture) {
            let src = from.create_view(&Default::default());
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lightair-media-premultiply"),
                layout: &self.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) }],
            });
            let view = to.create_view(&Default::default());
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("lightair-media-premultiply"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            queue.submit([enc.finish()]);
        }
    }
}

/// What a software decoder's picture is laid out as.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Upload {
    format: lightair_media::decode::PixelFormat,
    size: (u32, u32),
}

/// Turns one stream's decoded pictures into Lightair buffers (one per stream: it keeps its
/// pool, textures and conversions).
pub(crate) struct Pictures {
    /// VideoToolbox's transfer and turn (a hardware decoder's opaque pictures), the pictures
    /// as stored and turned upright.
    #[cfg(target_os = "macos")]
    transfer: Option<mac::Transfer>,
    #[cfg(target_os = "macos")]
    turn: Option<mac::Turn>,
    #[cfg(target_os = "macos")]
    stored: Option<mac::Pool>,
    #[cfg(target_os = "macos")]
    upright: Option<mac::Pool>,
    /// The renderer's conversion's output (the rest).
    #[cfg(target_os = "macos")]
    pool: Option<mac::Pool>,
    /// The straight-alpha picture before it's premultiplied (pictures with alpha).
    #[cfg(target_os = "macos")]
    straight: Option<wgpu::Texture>,
    #[cfg(target_os = "macos")]
    premultiply: Option<mac::Premultiply>,
    /// A software decoder's last picture's textures, written again by the next of the same
    /// layout (new textures each picture leave the GPU's memory growing).
    #[cfg(target_os = "macos")]
    uploaded: Option<(Upload, lightair_render::convert::Planes)>,
    /// The source's deinterlacing (macOS): the picture before, and its own pictures.
    #[cfg(target_os = "macos")]
    deint: crate::deinterlace::Deinterlacer,
    #[cfg(target_os = "macos")]
    source: Option<lightair_model::Id>,
    /// What the source's pictures last said of being interlaced, as told to the Inspector.
    #[cfg(target_os = "macos")]
    noted: Option<Option<bool>>,
    #[cfg(windows)]
    copier: crate::buffers::Copier,
    /// The video processor's conversion (`None` inside: none on this computer).
    #[cfg(windows)]
    gpu: Option<Option<crate::phone_decode::Gpu>>,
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
            #[cfg(target_os = "macos")]
            pool: None,
            #[cfg(target_os = "macos")]
            straight: None,
            #[cfg(target_os = "macos")]
            premultiply: None,
            #[cfg(target_os = "macos")]
            uploaded: None,
            #[cfg(target_os = "macos")]
            deint: Default::default(),
            #[cfg(target_os = "macos")]
            source: None,
            #[cfg(target_os = "macos")]
            noted: None,
            #[cfg(windows)]
            copier: crate::buffers::Copier::new(),
            #[cfg(windows)]
            gpu: None,
            #[cfg(windows)]
            scratch: Vec::new(),
            #[cfg(windows)]
            turned: Vec::new(),
            said: false,
        }
    }

    /// Pictures made up to `ahead` before the one waiting to be shown (Windows' media sources):
    /// a buffer isn't written again while the compositor may still be drawing it.
    #[cfg(windows)]
    pub(crate) fn ahead(ahead: usize) -> Pictures {
        Pictures { copier: crate::buffers::Copier::new().ahead(ahead), ..Pictures::new() }
    }

    /// The pictures of source `id`: deinterlaced as its settings say (macOS).
    #[cfg(target_os = "macos")]
    pub(crate) fn for_source(mut self, id: lightair_model::Id) -> Pictures {
        self.source = Some(id);
        self
    }

    /// `frame` as the pictures to show, each with when, as a part of the frame's time after its
    /// own: one (0), or two (0 and 0.5) when the source's deinterlacing makes a picture of each
    /// field.
    #[cfg(target_os = "macos")]
    pub(crate) fn buffers(&mut self, frame: &VideoFrame, look: Look) -> Vec<(f64, Buffer)> {
        let Some(id) = self.source else {
            return self.buffer(frame, look).map(|b| vec![(0.0, b)]).unwrap_or_default();
        };
        let fields = match &frame.image.pixels {
            Pixels::PixelBuffer(b) => crate::deinterlace::fields_of(b.buffer()),
            _ => None,
        };
        let interlaced = fields.map(|f| f.interlaced);
        if self.noted != Some(interlaced) {
            self.noted = Some(interlaced);
            crate::deinterlace::note_interlaced(id, interlaced);
        }
        let setting = crate::deinterlace::setting(id);
        let Some(b) = self.buffer(frame, look) else { return Vec::new() };
        // (a turned picture's fields run the other way: not deinterlaced; nor is an HDR
        // picture passed on as decoded)
        let bgra = objc2_core_video::CVPixelBufferGetPixelFormatType(&b) == objc2_core_video::kCVPixelFormatType_32BGRA;
        if !setting.on() || look.turns != 0 || !bgra {
            return vec![(0.0, b)];
        }
        let height = objc2_core_video::CVPixelBufferGetHeight(&b) as u32;
        let top_first = setting.order.top_first(fields.and_then(|f| f.top_first), height);
        self.deint.run(b, setting, top_first)
    }

    #[cfg(windows)]
    pub(crate) fn for_source(self, _id: lightair_model::Id) -> Pictures {
        self
    }

    #[cfg(windows)]
    pub(crate) fn buffers(&mut self, frame: &VideoFrame, look: Look) -> Vec<(f64, Buffer)> {
        self.buffer(frame, look).map(|b| vec![(0.0, b)]).unwrap_or_default()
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
        /// Whether a canvas of the show is HDR.
        fn hdr_canvas() -> bool {
            crate::show::snapshot()
                .is_some_and(|s| s.workspace.canvases.iter().any(|c| s.workspace.canvas_colour(c.id).is_hdr()))
        }
        /// The decoder's buffer tagged with `colour` where it doesn't say its own.
        fn tag_colour(buffer: &objc2_core_video::CVPixelBuffer, colour: Colour) {
            use objc2_core_video::{
                CVAttachmentMode, CVColorPrimariesGetStringForIntegerCodePoint,
                CVTransferFunctionGetStringForIntegerCodePoint, CVYCbCrMatrixGetStringForIntegerCodePoint,
                kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunctionKey, kCVImageBufferYCbCrMatrixKey,
            };
            type Named = extern "C-unwind" fn(
                std::ffi::c_int,
            ) -> Option<
                objc2_core_foundation::CFRetained<objc2_core_foundation::CFString>,
            >;
            let tag = |key: &objc2_core_foundation::CFString, code: u8, name: Named| {
                // SAFETY: a null attachment mode is allowed; the key is CoreVideo's
                let has = unsafe { buffer.attachment(key, std::ptr::null_mut()) }.is_some();
                if let (false, Some(value)) = (has, name(code as std::ffi::c_int)) {
                    // SAFETY: as above
                    unsafe { buffer.set_attachment(key, value.as_ref(), CVAttachmentMode::ShouldPropagate) };
                }
            };
            // SAFETY: CoreVideo's constants
            unsafe {
                tag(kCVImageBufferColorPrimariesKey, colour.primaries, CVColorPrimariesGetStringForIntegerCodePoint);
                tag(kCVImageBufferTransferFunctionKey, colour.transfer, CVTransferFunctionGetStringForIntegerCodePoint);
                tag(kCVImageBufferYCbCrMatrixKey, colour.matrix, CVYCbCrMatrixGetStringForIntegerCodePoint);
            }
        }
        use lightair_render::convert::{self, Kind, Siting, Spec};
        let image = &frame.image;
        // an HDR picture (PQ, HLG) while a canvas is HDR: the decoder's own buffer, tagged with
        // its colour, so each canvas converts it for itself (an HDR canvas keeps its HDR, an
        // SDR one tone-maps it, with the picture's own mastering peak)
        let colour = if image.colour == Colour::UNSPECIFIED { look.colour } else { image.colour };
        if let Pixels::PixelBuffer(b) = &image.pixels
            && !look.alpha
            && !look.flip
            && look.turns.is_multiple_of(4)
            && colour.is_hdr()
            && hdr_canvas()
        {
            let raw = std::ptr::NonNull::new(b.clone().into_raw().cast::<objc2_core_video::CVPixelBuffer>())?;
            // SAFETY: `into_raw` gave up the clone's reference, now this one's
            let buffer = unsafe { objc2_core_foundation::CFRetained::from_raw(raw) };
            tag_colour(&buffer, colour.or_default_for(b.size().0, b.size().1));
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::info!(?colour, "media: an HDR picture passed on as decoded, for the HDR canvas");
            }
            return Some(buffer);
        }
        if let Pixels::PixelBuffer(b) = &image.pixels
            && !look.alpha
            && !look.flip
        {
            return self.transferred(b.buffer(), look.turns);
        }
        let gpu = lightair_render::shared_gpu().ok()?;
        // the picture's planes on the GPU: a decoder's IOSurface where it is, memory uploaded
        let (planes, _decoded) = match &image.pixels {
            Pixels::PixelBuffer(b) => {
                // SAFETY: one reference given over to the renderer's buffer, released as it drops
                let pb = unsafe { lightair_render::texture::PixelBuffer::from_raw(b.clone().into_raw()) }?;
                (pb.planes(&gpu.device)?, Some(pb))
            }
            Pixels::Cpu(cpu) => (self.upload(&gpu.device, &gpu.queue, cpu)?, None),
        };
        let spec = Spec {
            colour: colour.or_default_for(planes.size.0, planes.size.1),
            siting: Siting::Left,
            turns: look.turns,
            flip: look.flip,
            out: None,
            // the picture's own mastering peak where the decoder tagged it
            peak_nits: _decoded.as_ref().and_then(|d| d.peak_nits()).unwrap_or(1000.0),
        };
        let size = spec.shown(planes.size);
        if self.pool.as_ref().is_none_or(|p| p.size != size) {
            self.pool = mac::Pool::new(size);
            self.straight = None;
        }
        let (out, target) = self.pool.as_ref()?.take_drawn(&gpu.device)?;
        let alpha = look.alpha || matches!(planes.kind, Kind::Planar { alpha: true, .. });
        if alpha {
            // straight in a float picture, then premultiplied into the buffer
            let straight = convert::convert(
                &gpu.device,
                &gpu.queue,
                &planes,
                &spec,
                wgpu::TextureFormat::Rgba16Float,
                self.straight.as_ref(),
            )?;
            self.premultiply.get_or_insert_with(|| mac::Premultiply::new(&gpu.device)).run(
                &gpu.device,
                &gpu.queue,
                &straight,
                &target,
            );
            self.straight = Some(straight);
        } else {
            convert::convert(&gpu.device, &gpu.queue, &planes, &spec, wgpu::TextureFormat::Bgra8Unorm, Some(&target))?;
        }
        // finished before it's published (and before the decoder may use its surface again)
        let done = gpu.queue.submit([]);
        let _ = gpu.device.poll(wgpu::PollType::Wait {
            submission_index: Some(done),
            timeout: Some(std::time::Duration::from_secs(1)),
        });
        Some(out)
    }

    /// A hardware decoder's opaque picture through VideoToolbox's pixel transfer into BGRA, and
    /// its rotation when the file has one (on the GPU, the matrix and range from the buffer's
    /// own attachments). Lighter than the renderer's conversion for these: it reads the
    /// decoder's surfaces without mapping them into this process's GPU memory.
    #[cfg(target_os = "macos")]
    fn transferred(&mut self, from: &objc2_core_video::CVPixelBuffer, turns: u8) -> Option<Buffer> {
        use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
        let pool = |slot: &mut Option<mac::Pool>, size: (u32, u32)| -> Option<Buffer> {
            if slot.as_ref().is_none_or(|p| p.size != size) {
                *slot = mac::Pool::new(size);
            }
            slot.as_ref()?.take()
        };
        let size = (CVPixelBufferGetWidth(from) as u32, CVPixelBufferGetHeight(from) as u32);
        let to = pool(&mut self.stored, size)?;
        if self.transfer.is_none() {
            self.transfer = mac::Transfer::new();
        }
        if !self.transfer.as_ref()?.run(from, &to) {
            return None;
        }
        if turns.is_multiple_of(4) {
            return Some(to);
        }
        let turned = if turns % 2 == 1 { (size.1, size.0) } else { size };
        let upright = pool(&mut self.upright, turned)?;
        if self.turn.is_none() {
            self.turn = mac::Turn::new();
        }
        self.turn.as_mut()?.run(&to, &upright, turns).then_some(upright)
    }

    /// `cpu`'s planes on the GPU, in the textures of the last picture when it's laid out the
    /// same (the GPU has finished with them: each picture is waited for).
    #[cfg(target_os = "macos")]
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cpu: &lightair_media::decode::CpuImage,
    ) -> Option<lightair_render::convert::Planes> {
        use lightair_render::convert::{self, Planes};
        let key = Upload { format: cpu.format, size: (cpu.width, cpu.height) };
        let copy = |p: &Planes| Planes {
            kind: p.kind,
            size: p.size,
            textures: p.textures.clone(),
            aspects: p.aspects.clone(),
        };
        if let Some((k, planes)) = &self.uploaded
            && *k == key
            && planes.textures.len() == cpu.planes.len()
        {
            for (t, plane) in planes.textures.iter().zip(&cpu.planes) {
                let rows = t.height();
                let bpp = t.format().block_copy_size(None)? as usize;
                if plane.stride < t.width() as usize * bpp || plane.data.len() < plane.stride * rows as usize {
                    // (an odd plane: uploaded afresh)
                    self.uploaded = None;
                    return self.upload(device, queue, cpu);
                }
                queue.write_texture(
                    t.as_image_copy(),
                    &plane.data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(plane.stride as u32),
                        rows_per_image: Some(rows),
                    },
                    t.size(),
                );
            }
            return Some(copy(planes));
        }
        let planes = convert::upload(device, queue, cpu)?;
        self.uploaded = Some((key, copy(&planes)));
        Some(planes)
    }

    #[cfg(windows)]
    fn make(&mut self, frame: &VideoFrame, look: Look) -> Option<Buffer> {
        let image = &frame.image;
        let cpu = match &image.pixels {
            Pixels::Cpu(cpu) => cpu,
            Pixels::D3d11(t) => {
                // through the GPU's video processor, straight into a buffer (on the buffers'
                // device, which the reader decodes on)
                if !crate::phone_decode::converts_on(t.device()) {
                    return None;
                }
                let gpu = self.gpu.get_or_insert_with(crate::phone_decode::Gpu::new).as_mut()?;
                let (_, _, w, h) = t.visible();
                // the file's own colour tags (HDR is tone-mapped to SDR by the processor)
                gpu.set_colour(if image.colour == Colour::UNSPECIFIED { look.colour } else { image.colour });
                return crate::phone_decode::texture_on_gpu(
                    t.texture(),
                    t.array_slice(),
                    gpu,
                    (w, h),
                    look.turns as u32 * 90,
                    &mut self.copier,
                );
            }
        };
        let size = (image.width, image.height);
        let stride = size.0 as usize * 4;
        self.scratch.resize(stride * size.1 as usize, 0);
        let colour = if image.colour == Colour::UNSPECIFIED { look.colour } else { image.colour };
        if !cpu_to_bgra(cpu, colour, &mut self.scratch, stride) {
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
