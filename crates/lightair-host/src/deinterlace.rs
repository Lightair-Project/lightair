//! Deinterlacing for interlaced inputs (a 1080i capture card, SDI, an interlaced media file): a
//! source's Off, Bob, Linear blend or Adaptive setting and field order (`deinterlace`,
//! `field_order`), and on macOS the GPU pass that applies them to the source's BGRA pictures.
//!
//! An interlaced picture holds two fields, the even lines (top field) and the odd lines (bottom
//! field), taken half a frame apart. A mode makes whole pictures of them:
//!
//! - **Bob**: one picture per field, each filled in by averaging the lines above and below the
//!   missing one. Twice the frame rate, half the height's detail in each picture, no combing.
//! - **Linear blend**: one picture per frame, every line a 1-2-1 blend with its neighbours. The
//!   frame rate stays; moving edges are soft, static detail loses a little sharpness.
//! - **Adaptive**: one picture per field, as Bob, but where nothing moves the missing lines are
//!   the other field's own lines (full detail), and where something moves they are interpolated
//!   along the edge. How much may be taken from the other field is limited by how much that
//!   spot changed over the last frame and between the fields around it, so a spot that moved
//!   never shows combing. Twice the frame rate.
//!
//! Written for Lightair from the general idea of motion-adaptive, spatio-temporal
//! deinterlacing (spatial prediction, temporal prediction, the temporal one held within the
//! motion seen); no other filter's code is used.
//!
//! Off by default and never switched on by itself: a source that says its pictures are
//! interlaced only shows "Off · interlaced source" in the Inspector (`interlaced`).

use std::collections::HashMap;
use std::sync::LazyLock;

use lightair_model::Id;
use parking_lot::Mutex;
use serde_json::Value;

/// How a source's interlaced pictures are made whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Off,
    Bob,
    Blend,
    Adaptive,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Off, Mode::Bob, Mode::Blend, Mode::Adaptive];

    /// The setting's value (`deinterlace`).
    pub fn key(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Bob => "bob",
            Mode::Blend => "blend",
            Mode::Adaptive => "adaptive",
        }
    }

    /// What the Inspector calls it.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Bob => "Bob (2× rate)",
            Mode::Blend => "Linear blend",
            Mode::Adaptive => "Adaptive (2× rate)",
        }
    }

    fn of(key: &str) -> Mode {
        Mode::ALL.into_iter().find(|m| m.key() == key).unwrap_or(Mode::Off)
    }
}

/// Which field of a picture comes first in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// What the source says of its pictures (the top field first when it says nothing, except
    /// standard definition, whose pictures are bottom field first).
    #[default]
    Auto,
    Top,
    Bottom,
}

impl Order {
    pub const ALL: [Order; 3] = [Order::Auto, Order::Top, Order::Bottom];

    /// The setting's value (`field_order`); Auto is the setting absent.
    pub fn key(self) -> Option<&'static str> {
        match self {
            Order::Auto => None,
            Order::Top => Some("top"),
            Order::Bottom => Some("bottom"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Order::Auto => "Auto",
            Order::Top => "Top field first",
            Order::Bottom => "Bottom field first",
        }
    }

    fn of(key: Option<&str>) -> Order {
        match key {
            Some("top") => Order::Top,
            Some("bottom") => Order::Bottom,
            _ => Order::Auto,
        }
    }

    /// Whether the top field is first: the choice, else what the source said, else by the
    /// picture's height (standard definition is bottom field first, the rest top).
    pub fn top_first(self, said: Option<bool>, height: u32) -> bool {
        match self {
            Order::Top => true,
            Order::Bottom => false,
            Order::Auto => said.unwrap_or(!matches!(height, 480 | 486 | 576)),
        }
    }
}

/// A source's deinterlacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Setting {
    pub mode: Mode,
    pub order: Order,
}

impl Setting {
    /// From a source's settings.
    pub fn from_json(s: &Value) -> Setting {
        Setting {
            mode: Mode::of(s["deinterlace"].as_str().unwrap_or("off")),
            order: Order::of(s["field_order"].as_str()),
        }
    }

    pub fn on(self) -> bool {
        self.mode != Mode::Off
    }
}

// ------------------------------------------------------------------ what the host keeps

static SETTINGS: LazyLock<Mutex<HashMap<Id, Setting>>> = LazyLock::new(Default::default);
static INTERLACED: LazyLock<Mutex<HashMap<Id, bool>>> = LazyLock::new(Default::default);

/// A media source's deinterlacing, read by its pictures as each is made (changed without
/// playing again).
pub fn set(source: Id, setting: Setting) {
    SETTINGS.lock().insert(source, setting);
}

/// A media source's deinterlacing (read by macOS's media pictures; Windows' don't deinterlace yet).
#[cfg(target_os = "macos")]
pub(crate) fn setting(source: Id) -> Setting {
    SETTINGS.lock().get(&source).copied().unwrap_or_default()
}

/// What the source's newest pictures say of themselves: interlaced or not (`None`: they don't
/// say).
pub fn note_interlaced(source: Id, interlaced: Option<bool>) {
    let mut map = INTERLACED.lock();
    match interlaced {
        Some(v) => {
            if map.get(&source) != Some(&v) {
                map.insert(source, v);
            }
        }
        None => {
            map.remove(&source);
        }
    }
}

/// Whether the source's pictures say they are interlaced (`None`: not known).
pub fn interlaced(source: Id) -> Option<bool> {
    INTERLACED.lock().get(&source).copied()
}

/// The source is gone.
pub fn forget(source: Id) {
    SETTINGS.lock().remove(&source);
    INTERLACED.lock().remove(&source);
}

/// What a picture says of its fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub interlaced: bool,
    /// Which field is first, when it says.
    pub top_first: Option<bool>,
}

#[cfg(target_os = "macos")]
pub use mac::{Deinterlacer, fields_of};

#[cfg(target_os = "macos")]
mod mac {
    use objc2_core_foundation::{CFNumber, CFRetained, CFString};
    use objc2_core_video::{
        CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVImageBufferFieldCountKey,
        kCVImageBufferFieldDetailKey, kCVImageBufferFieldDetailSpatialFirstLineEarly,
        kCVImageBufferFieldDetailSpatialFirstLineLate, kCVImageBufferFieldDetailTemporalBottomFirst,
        kCVImageBufferFieldDetailTemporalTopFirst,
    };

    use super::{Fields, Mode, Setting};
    use crate::buffers::Buffer;
    use crate::media_pictures::mac::Pool;

    /// How long a pass may take before the picture is shown as it came.
    const GPU_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

    /// What `buffer` says of its fields (CoreVideo's field count and detail); `None` when it
    /// says nothing.
    pub fn fields_of(buffer: &CVPixelBuffer) -> Option<Fields> {
        // SAFETY: CoreVideo's constant keys; the mode isn't asked for
        let count = unsafe { buffer.attachment(kCVImageBufferFieldCountKey, std::ptr::null_mut()) }?;
        let count = count.downcast::<CFNumber>().ok()?.as_i32()?;
        if count < 2 {
            return Some(Fields { interlaced: false, top_first: None });
        }
        // SAFETY: as above
        let detail = unsafe { buffer.attachment(kCVImageBufferFieldDetailKey, std::ptr::null_mut()) }
            .and_then(|d| d.downcast::<CFString>().ok());
        let top_first = detail.and_then(|d: CFRetained<CFString>| {
            // SAFETY: CoreVideo's constant values, read only
            let (top, bottom) = unsafe {
                (
                    [kCVImageBufferFieldDetailTemporalTopFirst, kCVImageBufferFieldDetailSpatialFirstLineEarly],
                    [kCVImageBufferFieldDetailTemporalBottomFirst, kCVImageBufferFieldDetailSpatialFirstLineLate],
                )
            };
            if top.iter().any(|k| **k == *d) {
                Some(true)
            } else if bottom.iter().any(|k| **k == *d) {
                Some(false)
            } else {
                None
            }
        });
        Some(Fields { interlaced: true, top_first })
    }

    const SHADER: &str = r#"
struct U {
    parity: u32,
    mode: u32,
    first: u32,
    have_prev: u32,
}

@group(0) @binding(0) var cur: texture_2d<f32>;
@group(0) @binding(1) var prv: texture_2d<f32>;
@group(0) @binding(2) var<uniform> u: U;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
}

fn at(t: texture_2d<f32>, x: i32, y: i32) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(t));
    return textureLoad(t, vec2<i32>(clamp(x, 0, d.x - 1), clamp(y, 0, d.y - 1)), 0);
}

fn luma(c: vec4<f32>) -> f32 {
    return dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn spread(a: vec4<f32>, b: vec4<f32>) -> f32 {
    let d = abs(a.rgb - b.rgb);
    return max(d.r, max(d.g, d.b));
}

// mode 0: bob, 1: linear blend, 2: adaptive
@fragment
fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let x = i32(p.x);
    let y = i32(p.y);
    let h = i32(textureDimensions(cur).y);
    // the lines above and below, of the other field (the nearest one that exists at the edges)
    var up = y - 1;
    if (up < 0) { up = y + 1; }
    var dn = y + 1;
    if (dn > h - 1) { dn = y - 1; }

    if (u.mode == 1u) {
        return (at(cur, x, up) + 2.0 * at(cur, x, y) + at(cur, x, dn)) * 0.25;
    }
    // a line this field has
    if ((u32(y) & 1u) == u.parity) {
        return at(cur, x, y);
    }
    let a = at(cur, x, up);
    let b = at(cur, x, dn);
    var s = (a + b) * 0.5;
    if (u.mode == 0u) {
        return s;
    }

    // spatial prediction along the edge: the direction (up to two pixels either way) whose two
    // ends agree best, the straight one winning ties
    var best = abs(luma(a) - luma(b));
    for (var k = 1; k <= 2; k = k + 1) {
        for (var sgn = 0; sgn < 2; sgn = sgn + 1) {
            let o = select(k, -k, sgn == 1);
            let a2 = at(cur, x + o, up);
            let b2 = at(cur, x - o, dn);
            let score = abs(luma(a2) - luma(b2)) + 0.02;
            if (score < best) {
                best = score;
                s = (a2 + b2) * 0.5;
            }
        }
    }

    // temporal prediction: the line as the other field had it, before and (for a picture's
    // first field) after this field's time
    let o_next = at(cur, x, y);
    var d = o_next;
    var motion = 0.0;
    if (u.have_prev == 1u) {
        let o_prev = at(prv, x, y);
        if (u.first == 1u) {
            d = (o_prev + o_next) * 0.5;
            motion = spread(o_prev, o_next) * 0.5;
        }
        // how much this spot changed over the last frame (this field's lines then and now)
        let over = (spread(at(prv, x, up), a) + spread(at(prv, x, dn), b)) * 0.5;
        motion = max(motion, over);
    } else {
        // nothing before: no weaving
        motion = 1.0;
    }
    // the other field's line has to fit between this field's own lines above and below it: where
    // it doesn't, it was something that has moved on since (a picture's second field has no later
    // field to show it by)
    let tol = vec4<f32>(0.1);
    d = clamp(d, min(a, b) - tol, max(a, b) + tol);
    return clamp(s, d - vec4<f32>(motion), d + vec4<f32>(motion));
}
"#;

    /// The GPU's side of one source's deinterlacer.
    struct Pipes {
        layout: wgpu::BindGroupLayout,
        pipeline: wgpu::RenderPipeline,
    }

    impl Pipes {
        fn new(device: &wgpu::Device) -> Pipes {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lightair-deinterlace"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            let texture = |binding| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("lightair-deinterlace"),
                entries: &[
                    texture(0),
                    texture(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lightair-deinterlace"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("lightair-deinterlace"),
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
            Pipes { layout, pipeline }
        }
    }

    /// One source's deinterlacer: the picture before the one being made whole, and a pool of
    /// its own pictures.
    #[derive(Default)]
    pub struct Deinterlacer {
        pipes: Option<Pipes>,
        previous: Option<Buffer>,
        pool: Option<Pool>,
        said: bool,
    }

    // SAFETY: CoreVideo's buffers and pools are reference counted thread-safely; a deinterlacer
    // is used by one thread at a time.
    unsafe impl Send for Deinterlacer {}

    impl Deinterlacer {
        /// `frame` made whole as `setting` says, `top_first` saying which of its fields is first:
        /// the pictures to show, each with when, as a part of a frame's time after the frame's own
        /// (0 and 0.5 for a mode with two pictures). Off, and anything the GPU can't do, gives
        /// the frame itself.
        pub fn run(&mut self, frame: Buffer, setting: Setting, top_first: bool) -> Vec<(f64, Buffer)> {
            if !setting.on() {
                self.previous = None;
                return vec![(0.0, frame)];
            }
            let made = self.pass(&frame, setting.mode, top_first);
            self.previous = Some(frame.clone());
            match made {
                Some(pictures) => pictures,
                None => {
                    if !self.said {
                        self.said = true;
                        tracing::warn!("deinterlace: the GPU pass couldn't run; pictures shown as they come");
                    }
                    vec![(0.0, frame)]
                }
            }
        }

        /// Forgets the picture before (a seek, a restart).
        pub fn reset(&mut self) {
            self.previous = None;
        }

        fn pass(&mut self, frame: &Buffer, mode: Mode, top_first: bool) -> Option<Vec<(f64, Buffer)>> {
            let gpu = lightair_render::shared_gpu().ok()?;
            let size = (CVPixelBufferGetWidth(frame) as u32, CVPixelBufferGetHeight(frame) as u32);
            if self
                .previous
                .as_ref()
                .is_some_and(|p| (CVPixelBufferGetWidth(p) as u32, CVPixelBufferGetHeight(p) as u32) != size)
            {
                self.previous = None;
            }
            if self.pool.as_ref().is_none_or(|p| p.size != size) {
                self.pool = Pool::new(size);
            }
            let pool = self.pool.as_ref()?;
            let pipes = self.pipes.get_or_insert_with(|| Pipes::new(&gpu.device));
            let have_prev = self.previous.is_some();
            let cur = lightair_engine::gpu::apple::sampled(&gpu.device, frame)?;
            let prev = match &self.previous {
                Some(p) => lightair_engine::gpu::apple::sampled(&gpu.device, p)?,
                None => lightair_engine::gpu::apple::sampled(&gpu.device, frame)?,
            };
            let (cur_view, prev_view) = (cur.create_view(&Default::default()), prev.create_view(&Default::default()));
            // the pictures: (field drawn, is a picture's first field, when)
            let first = u32::from(!top_first);
            let plan: Vec<(u32, bool, f64)> = match mode {
                Mode::Blend => vec![(0, true, 0.0)],
                _ => vec![(first, true, 0.0), (1 - first, false, 0.5)],
            };
            let mode_code = match mode {
                Mode::Bob => 0u32,
                Mode::Blend => 1,
                _ => 2,
            };
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let mut made = Vec::new();
            let mut targets = Vec::new();
            for (parity, is_first, when) in plan {
                let (out, target) = pool.take_drawn(&gpu.device)?;
                let uniforms = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lightair-deinterlace"),
                    size: 16,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let words = [parity, mode_code, u32::from(is_first), u32::from(have_prev)];
                let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
                gpu.queue.write_buffer(&uniforms, 0, &bytes);
                let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lightair-deinterlace"),
                    layout: &pipes.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&cur_view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&prev_view) },
                        wgpu::BindGroupEntry { binding: 2, resource: uniforms.as_entire_binding() },
                    ],
                });
                let view = target.create_view(&Default::default());
                {
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("lightair-deinterlace"),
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
                    rp.set_pipeline(&pipes.pipeline);
                    rp.set_bind_group(0, &group, &[]);
                    rp.draw(0..3, 0..1);
                }
                made.push((when, out));
                targets.push((target, uniforms));
            }
            let done = gpu.queue.submit([encoder.finish()]);
            let waited =
                gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(done), timeout: Some(GPU_WAIT) }).is_ok();
            // the textures over the pictures' memory go once the GPU is done with them
            drop(targets);
            drop((cur_view, prev_view, cur, prev));
            waited.then_some(made)
        }
    }
}
