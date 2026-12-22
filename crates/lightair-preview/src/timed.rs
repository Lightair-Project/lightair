//! Effects that work across frames, drawn by the compositor on a source's picture before the
//! renderer's own effects (macOS, with `LIGHTAIR_ENGINE=own`):
//!
//! - **Freeze** (`lightair_freeze`): `frozen` holds the picture from the moment it's switched on
//!   (and again whenever the source is shown again); `hold_ms` thaws it after that long (0: until
//!   switched off); `fade` lets that much of the live picture through, under the frozen one.
//! - **Render delay** (`gpu_delay`): the picture `delay_ms` ago, from a ring of copies.
//! - **Scroll** (`scroll_filter`): the picture moving `speed_x`, `speed_y` pixels a second,
//!   wrapping round with `loop` (on by default), else moving off and leaving it transparent.
//! - **React to sound** (`lightair_audio_react`): with a track's level (`track`, from
//!   `floor_db` up), the picture grows (`react` 0), fades in (1), glows (2) or shakes (3), by
//!   `amount`.
//! - **Face blur** (`lightair_face_blur`): every face Vision finds, pixelated (`style` 0) or
//!   blurred (1) by `strength`, with `grow` around it.
//! - **Auto-frame** (`lightair_autoframe`): crops in on the biggest face at a shot size (`shot`
//!   0 close, 1 medium, 2 wide), no closer than `max_zoom`, easing there at `speed`.
//!
//! - **Object mask** (`lightair_source_mask`): cut to another source's picture this frame
//!   (`source`, its id; stretched over this one): its alpha (`mode` 0) or its brightness (1),
//!   `invert`ed or not.
//! - **Camera motion** and **Ambience** (`studio.motion`, `studio.ambience`): the camera
//!   looks' post pass (`crate::post`).
//! - **Face stickers** (`studio.stickers`) and the looks' **landmarks overlay**
//!   (`show_landmarks`): `crate::stickers`. The landmarks are drawn over the first stickers
//!   effect, or before every other effect here when there's none.
//!
//! Faces are found with Apple's Vision on a small copy of the source's picture, on a thread of each
//! source's own: every third frame for framing. Face blur looks at every one and shows a picture only
//! once its faces are known, a few hundredths of a second later, before any other effect here. A picture
//! made here (not a buffer) can't be looked at: Face blur hides it whole.
//!
//! They're drawn on the picture before every other picture effect of the source. A source with
//! them after another picture effect in its stack is still drawn so, and the log says once that
//! its effects aren't all drawn as stacked (`compose`'s `skipped_effects`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use lightair_engine::gpu::Gpu;
use lightair_host::bridge;
use lightair_host::show::ScreenDrawn;
use lightair_model::{Effect, Id, Source};
use lightair_render::media::Picture;
use lightair_render::scene::Shot;

use crate::buffer_gpu::Which;

pub(crate) const FREEZE: &str = "lightair_freeze";
pub(crate) const DELAY: &str = "gpu_delay";
pub(crate) const SCROLL: &str = "scroll_filter";
pub(crate) const REACT: &str = lightair_model::catalog::AUDIO_REACT_KIND;
pub(crate) const FACE_BLUR: &str = lightair_model::catalog::FACE_BLUR_KIND;
pub(crate) const AUTOFRAME: &str = lightair_model::catalog::AUTOFRAME_KIND;
pub(crate) const MASK: &str = lightair_model::catalog::OBJECT_MASK_KIND;

/// The source an object mask cuts to, when it names one.
pub(crate) fn mask_source(e: &Effect) -> Option<Id> {
    let id = e.settings.get("source")?.as_str().filter(|s| !s.is_empty())?;
    serde_json::from_value(serde_json::Value::String(id.to_string())).ok()
}

/// The copy of the picture the face detector looks at is at most this wide.
const WATCH_WIDTH: usize = 320;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// The most copies a delay keeps (half a second at 60 frames a second, and a little more).
const MOST_DELAYED: usize = 40;

const SHADER: &str = r#"
struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct P {
    offset: vec2<f32>, wrap: f32, opacity: f32, scale: f32, gain: f32, pad: vec2<f32>,
    // object mask: on (2), brightness (block 1), inverted (style 1)
    mode: f32, block: f32, style: f32, pad2: f32,
};
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;
// an object mask's picture (else the picture itself, unused)
@group(0) @binding(3) var mask: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    let q = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: Out;
    o.pos = vec4<f32>(q * 2.0 - 1.0, 0.0, 1.0);
    o.uv = vec2<f32>(q.x, 1.0 - q.y);
    return o;
}

@fragment
fn fs(v: Out) -> @location(0) vec4<f32> {
    if (p.mode > 1.5) {
        // object mask: block says alpha (0) or brightness (1), style inverted (1)
        let m = textureSampleLevel(mask, linear, v.uv, 0.0);
        var a = m.a;
        if (p.block > 0.5) {
            a = clamp(dot(m.rgb, vec3<f32>(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
        }
        if (p.style > 0.5) {
            a = 1.0 - a;
        }
        return textureSampleLevel(picture, linear, v.uv, 0.0) * a;
    }
    var uv = (v.uv - vec2<f32>(0.5)) / p.scale + vec2<f32>(0.5) + p.offset;
    if (p.wrap > 0.5) {
        uv = fract(uv);
    } else if (uv.x < 0.0 || uv.y < 0.0 || uv.x > 1.0 || uv.y > 1.0) {
        return vec4<f32>(0.0);
    }
    let c = textureSampleLevel(picture, linear, uv, 0.0);
    return vec4<f32>(min(c.rgb * p.gain, vec3<f32>(c.a)), c.a) * p.opacity;
}
"#;

/// Whether `e` is one of the effects drawn here.
pub(crate) fn is_timed(e: &Effect) -> bool {
    matches!(
        e.kind.as_str(),
        FREEZE
            | DELAY
            | SCROLL
            | REACT
            | FACE_BLUR
            | AUTOFRAME
            | MASK
            | crate::post::MOTION
            | crate::post::AMBIENCE
            | crate::stickers::KIND
    )
}

/// Whether `source` has Face blur on.
pub(crate) fn hides_faces(source: &Source) -> bool {
    source.effects.iter().any(|e| e.enabled && e.kind == FACE_BLUR)
}

/// What's shown for a picture of `size` whose faces couldn't be hidden: plain grey.
pub(crate) fn hidden(size: (u32, u32)) -> Shot {
    Shot::rgba([0x30, 0x30, 0x34, 0xFF].repeat(size.0 as usize * size.1 as usize), size)
}

/// For checks (test copies only): the face finder failing (1) or hanging (2), or the picture not
/// readable (3); 0: as it is.
#[cfg(feature = "test-hooks")]
pub static FACES_CHECK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(feature = "test-hooks")]
fn check_says(what: u8) -> bool {
    FACES_CHECK.load(std::sync::atomic::Ordering::Relaxed) == what
}

#[cfg(not(feature = "test-hooks"))]
fn check_says(_: u8) -> bool {
    false
}

/// The pipelines, made once: a plain copy and one blended over what's there (premultiplied).
struct Pass {
    copy: wgpu::RenderPipeline,
    over: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl Pass {
    fn new(device: &wgpu::Device) -> Pass {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("timed"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("timed"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("timed"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("timed"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("timed"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Pass {
            copy: pipeline(None),
            over: pipeline(Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING)),
            layout,
            sampler,
        }
    }
}

/// One draw into a target: a picture, moved by `offset` (a fraction of its size), wrapping or
/// not, at `opacity`, replacing what's there or over it.
struct Draw<'a> {
    from: &'a wgpu::Texture,
    offset: (f32, f32),
    wrap: bool,
    opacity: f32,
    over: bool,
    /// Bigger about its middle (1: as it is), and brighter (1: as it is).
    scale: f32,
    gain: f32,
    /// An object mask's picture (block: brightness; style: inverted).
    block: f32,
    style: f32,
    mask: Option<&'a wgpu::Texture>,
}

impl<'a> Draw<'a> {
    /// `from` as it is.
    fn copy(from: &'a wgpu::Texture) -> Draw<'a> {
        Draw {
            from,
            offset: (0.0, 0.0),
            wrap: false,
            opacity: 1.0,
            over: false,
            scale: 1.0,
            gain: 1.0,
            block: 1.0,
            style: 0.0,
            mask: None,
        }
    }
}

/// A source's state across frames.
#[derive(Default)]
struct State {
    /// The frozen picture, and when it froze; `None` while not frozen.
    frozen: Option<(wgpu::Texture, Instant)>,
    /// Freeze is on (a change to on freezes again).
    freezing: bool,
    /// The delay's copies, oldest first, with when each was taken.
    delayed: VecDeque<(Instant, wgpu::Texture)>,
    /// Copies free to reuse.
    spare: Vec<wgpu::Texture>,
    /// The scroll's offset (pixels) and when it last moved.
    scrolled: (f32, f32),
    moved: Option<Instant>,
    /// What each effect draws into, in turn.
    outs: Vec<wgpu::Texture>,
    /// React to sound: the level as it moves (0..1: up at once, down slowly), when it last
    /// moved, and the shake's random numbers.
    level: f32,
    reacted: Option<Instant>,
    seed: u32,
    /// The faces seen (Face blur, Auto-frame), and Auto-frame's view as it moves (x, y, w, h
    /// in 0..1) and when it last moved.
    watch: Option<Watch>,
    /// The picture the last look was given: the same one isn't looked at again.
    given: Option<Which>,
    /// Face blur's pictures whose faces are still being looked for, and when it last showed one.
    held: VecDeque<Held>,
    shown: Option<Instant>,
    /// When the picture it shows was captured.
    shown_taken: Option<i64>,
    shown_drawn: Option<ScreenDrawn>,
    view: Option<[f32; 4]>,
    framed: Option<Instant>,
    /// The face the stickers and landmarks follow, and when the stickers' animations started.
    faces: Option<crate::stickers::Faces>,
    started: Option<Instant>,
}

/// Every face in a source's picture, found on a thread of its own from a small copy of it: by
/// Apple's Vision (macOS), by Windows' own face detector (Windows, the copy scaled down on the GPU
/// and read back). Looks are numbered: Face blur shows a picture once the look that covers it is done.
struct Watch {
    to: std::sync::mpsc::SyncSender<(u64, Vec<u8>, usize, usize)>,
    /// The last few looks, oldest first.
    found: std::sync::Arc<parking_lot::Mutex<VecDeque<Looked>>>,
    /// The last look asked for.
    given: u64,
    frames: u32,
    #[cfg(windows)]
    shrinker: lightair_host::buffers_small::Shrinker,
}

/// What one look at a picture gave.
struct Looked {
    n: u64,
    /// The faces (x, y, w, h, 0..1 from the top left); `None` when the detector couldn't look.
    faces: Option<Vec<[f32; 4]>>,
    /// When the detector was done with it.
    done: Instant,
}

/// How long a look counts for framing, and how long Face blur keeps showing its last picture while
/// the detector takes its time, before it hides the whole picture.
const LOOK_LASTS: Duration = Duration::from_millis(700);

/// A picture waiting for its look.
struct Held {
    picture: wgpu::Texture,
    /// The look that covers it: its own, or the next one after it.
    needs: u64,
    /// The part of the source's picture it shows (x, y, w, h, 0..1): a screen zoomed in.
    view: [f32; 4],
    /// When it was captured.
    taken: Option<i64>,
    /// How it was drawn, when it's a screen's.
    drawn: Option<ScreenDrawn>,
}

/// The most pictures that wait.
const MOST_HELD: usize = 12;
/// This many done at once are shown one after the other; with more, the older ones are left out.
const RUNS: usize = 3;

impl Watch {
    fn new() -> Option<Watch> {
        let (to, from) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>, usize, usize)>(1);
        let found = std::sync::Arc::new(parking_lot::Mutex::new(VecDeque::new()));
        let into = found.clone();
        std::thread::Builder::new()
            .name("lightair-faces".into())
            .spawn(move || {
                while let Ok((n, mut bytes, w, h)) = from.recv() {
                    while check_says(2) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    let faces = lightair_host::vision::find(&mut bytes, w, h, w * 4).filter(|_| !check_says(1));
                    let mut found = into.lock();
                    found.push_back(Looked { n, faces, done: Instant::now() });
                    while found.len() > MOST_HELD {
                        found.pop_front();
                    }
                }
            })
            .ok()?;
        Some(Watch {
            to,
            found,
            given: 0,
            frames: 0,
            #[cfg(windows)]
            shrinker: lightair_host::buffers_small::Shrinker::new(),
        })
    }

    /// Hands the detector a small copy of `buffer` (one time in `every`; dropped while it's busy), scaled
    /// down on the GPU. Whether it took it.
    #[cfg(windows)]
    fn look(&mut self, buffer: &bridge::Buffer, every: u32) -> bool {
        self.frames += 1;
        if !self.frames.is_multiple_of(every) {
            return false;
        }
        let (w, h) = buffer.size();
        if w == 0 || h == 0 {
            return false;
        }
        let step = (w as usize).div_ceil(WATCH_WIDTH).max(1);
        let (sw, sh) = (w as usize / step, h as usize / step);
        let small = self.shrinker.read(buffer, (sw as u32, sh as u32));
        small.is_some_and(|small| self.give(small, sw, sh))
    }

    /// Hands Vision a small copy of `buffer` (one time in `every`; dropped while it's busy). Whether it
    /// took it.
    #[cfg(target_os = "macos")]
    fn look(&mut self, buffer: &bridge::Buffer, every: u32) -> bool {
        use objc2_core_video::{
            CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
            CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
        };
        self.frames += 1;
        if !self.frames.is_multiple_of(every) {
            return false;
        }
        let (w, h) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
        if w == 0 || h == 0 {
            return false;
        }
        let step = w.div_ceil(WATCH_WIDTH).max(1);
        let (sw, sh) = (w / step, h / step);
        let mut small = Vec::with_capacity(sw * sh * 4);
        // SAFETY: the buffer's bytes are read only while it's locked, within its rows
        unsafe {
            if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
                return false;
            }
            let base = CVPixelBufferGetBaseAddress(buffer) as *const u8;
            let stride = CVPixelBufferGetBytesPerRow(buffer);
            if !base.is_null() {
                for y in 0..sh {
                    let row = std::slice::from_raw_parts(base.add(y * step * stride), w * 4);
                    for x in 0..sw {
                        small.extend_from_slice(&row[x * step * 4..x * step * 4 + 4]);
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        }
        small.len() == sw * sh * 4 && self.give(small, sw, sh)
    }

    /// Whether the last look, `given` a picture, covers this one: whether they're the same (`None`: not
    /// known, so a new one). A look
    /// that failed doesn't count: the picture is looked at again.
    fn covers(&self, given: Option<&Which>, picture: Option<&Which>) -> bool {
        if picture.is_none() || given != picture {
            return false;
        }
        let mut found = self.found.lock();
        match found.back_mut().filter(|l| l.n == self.given) {
            Some(l) if l.faces.is_none() => false,
            Some(l) => {
                // (what it found holds as long as the picture does)
                l.done = Instant::now();
                true
            }
            // being looked at now
            None => true,
        }
    }

    fn give(&mut self, small: Vec<u8>, w: usize, h: usize) -> bool {
        let took = self.to.try_send((self.given + 1, small, w, h)).is_ok();
        self.given += u64::from(took);
        took
    }

    /// The faces seen lately, for framing (none after a moment without any, or when they couldn't
    /// be looked for).
    fn faces(&self) -> Vec<[f32; 4]> {
        let f = self.found.lock();
        f.back().filter(|l| l.done.elapsed() < LOOK_LASTS).and_then(|l| l.faces.clone()).unwrap_or_default()
    }

    /// The last look done.
    fn done(&self) -> u64 {
        self.found.lock().back().map_or(0, |l| l.n)
    }

    /// The faces to hide in a picture look `n` covers: those of that look and of the ones beside it, so
    /// one that moved, or that a single look missed, is hidden where it was too. `None` when that look
    /// failed: everything is hidden then.
    fn around(&self, n: u64) -> Option<Vec<[f32; 4]>> {
        let f = self.found.lock();
        f.iter().find(|l| l.n == n)?.faces.as_ref()?;
        let near = f.iter().filter(|l| l.n.abs_diff(n) <= 1);
        Some(near.filter_map(|l| l.faces.as_ref()).flatten().copied().collect())
    }
}

/// The view that frames `face` (a box in the picture) at `shot`, kept inside the picture.
fn framing(face: Option<[f32; 4]>, shot: i64, max_zoom: f32) -> [f32; 4] {
    let Some([fx, fy, fw, fh]) = face else { return [0.0, 0.0, 1.0, 1.0] };
    // how much of the frame's height the face fills
    let fill = match shot {
        0 => 0.45,
        2 => 0.16,
        _ => 0.28,
    };
    let zoom = (fill / fh.max(0.01)).clamp(1.0, max_zoom);
    let (vw, vh) = (1.0 / zoom, 1.0 / zoom);
    // the face a little above the middle (headroom)
    let (cx, cy) = (fx + fw * 0.5, fy + fh * 0.5 + vh * 0.08);
    let x = (cx - vw / 2.0).clamp(0.0, 1.0 - vw);
    let y = (cy - vh / 2.0).clamp(0.0, 1.0 - vh);
    [x, y, vw, vh]
}

/// The compositor's effects that work across frames, by source (or by a pointer drawn on one).
#[derive(Default)]
pub(crate) struct Timed {
    pass: Option<Pass>,
    post: Option<crate::post::Post>,
    stickers: Option<crate::stickers::Stickers>,
    face_blur: Option<lightair_render::face_blur::Pass>,
    states: HashMap<Id, State>,
    /// When each source's picture given for this frame was captured, and the one Face blur shows of it.
    taken: HashMap<Id, i64>,
    /// Which picture of each captured or provided source this frame shows (a number of its own).
    pictures: HashMap<Id, u64>,
    showing: HashMap<Id, i64>,
    /// How the screen a key is of was drawn for this frame, and how the picture Face blur shows of it was.
    drawing: HashMap<Id, ScreenDrawn>,
    drawn: HashMap<Id, ScreenDrawn>,
}

impl Timed {
    /// A frame begins: when each captured source's picture in it was captured.
    pub(crate) fn begin(&mut self, taken: HashMap<Id, i64>) {
        self.taken = taken;
        self.showing.clear();
        self.drawing.clear();
        self.drawn.clear();
    }

    /// Which picture each source shows in this frame.
    pub(crate) fn pictures(&mut self, pictures: HashMap<Id, u64>) {
        self.pictures = pictures;
    }

    /// The screen kept by `key` is drawn so in this frame (its zoom and pointer).
    pub(crate) fn drawing(&mut self, key: Id, drawn: ScreenDrawn) {
        self.drawing.insert(key, drawn);
    }

    /// How the picture this frame shows of the screen kept by `key` was drawn, while Face blur keeps it a
    /// few frames behind.
    pub(crate) fn drawn(&self, key: Id) -> Option<&ScreenDrawn> {
        self.drawn.get(&key)
    }

    /// When the picture of `source` this frame shows was captured, while Face blur keeps it a few frames
    /// behind.
    pub(crate) fn showing(&self, source: Id) -> Option<i64> {
        self.showing.get(&source).copied()
    }

    /// Lets go of the states not in `shown` (a frozen source shown again freezes anew).
    pub(crate) fn keep(&mut self, shown: &HashSet<Id>) {
        self.states.retain(|id, _| shown.contains(id));
    }

    /// `shot` (of `buffer`, `source`'s picture, or a texture made here) with `source`'s timed
    /// effects drawn on it, in order; `None` when it has none on, or the GPU couldn't. `key`: what
    /// they're kept by from frame to frame (the source's id, or a pointer's drawn on it). `view`: the
    /// part of the source's picture `shot` shows (0..1).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw(
        &mut self,
        gpu: &Gpu,
        key: Id,
        source: &Source,
        shot: &Shot,
        buffer: Option<&bridge::Buffer>,
        masks: &HashMap<Id, wgpu::Texture>,
        view: [f32; 4],
    ) -> Option<Shot> {
        let mut effects: Vec<&Effect> = source.effects.iter().filter(|e| e.enabled && is_timed(e)).collect();
        // the landmarks overlay: over the first stickers effect, else a step of its own first
        let mut landmarks = crate::stickers::show_landmarks(source);
        let marks = (landmarks && !effects.iter().any(|e| e.kind == crate::stickers::KIND))
            .then(|| Effect::new("Face landmarks", crate::stickers::LANDMARKS, serde_json::Value::Null));
        if let Some(m) = &marks {
            effects.insert(0, m);
        }
        // (faces first: what freezes, delays or moves the picture after it has them hidden already)
        effects.sort_by_key(|e| e.kind != FACE_BLUR);
        let blurs = effects.first().is_some_and(|e| e.kind == FACE_BLUR);
        if effects.is_empty() {
            self.states.remove(&key);
            return None;
        }
        if check_says(3) {
            return None;
        }
        let device = gpu.device();
        let pass = self.pass.get_or_insert_with(|| Pass::new(device));
        let post = &mut self.post;
        let stickers = &mut self.stickers;
        let mut current = match &shot.picture {
            Picture::Texture(t) => t.clone(),
            #[cfg(target_os = "macos")]
            Picture::Buffer(_) => crate::buffer_gpu::sampled(device, buffer?)?,
            Picture::Rgba(_) => return None,
        };
        let size = (current.width(), current.height());
        let shown_size = shot.size;
        let state = self.states.entry(key).or_default();
        let now = Instant::now();
        for (n, e) in effects.iter().enumerate() {
            let num = |k: &str, d: f64| e.settings.get(k).and_then(serde_json::Value::as_f64).unwrap_or(d);
            let flag = |k: &str, d: bool| e.settings.get(k).and_then(serde_json::Value::as_bool).unwrap_or(d);
            while state.outs.len() <= n {
                state.outs.push(texture(device, size));
            }
            if (state.outs[n].width(), state.outs[n].height()) != size {
                state.outs[n] = texture(device, size);
                state.shown = None;
            }
            let out = state.outs[n].clone();
            match e.kind.as_str() {
                FREEZE => {
                    let on = flag("frozen", true);
                    if on && !state.freezing {
                        state.frozen = None;
                    }
                    state.freezing = on;
                    if !on {
                        state.frozen = None;
                        continue;
                    }
                    let hold = num("hold_ms", 0.0).max(0.0) as u64;
                    let fade = num("fade", 0.0).clamp(0.0, 1.0) as f32;
                    if state.frozen.as_ref().is_none_or(|(t, _)| (t.width(), t.height()) != size) {
                        let held = take(&mut state.spare, device, size);
                        run(gpu, pass, &held, &[Draw::copy(&current)]);
                        state.frozen = Some((held, now));
                    }
                    let (held, since) = state.frozen.as_ref()?;
                    if hold > 0 && now.duration_since(*since) >= Duration::from_millis(hold) {
                        // thawed: the live picture
                        continue;
                    }
                    let mut draws = Vec::new();
                    if fade > 0.0 {
                        draws.push(Draw::copy(&current));
                    }
                    draws.push(Draw { opacity: 1.0 - fade, over: fade > 0.0, ..Draw::copy(held) });
                    run(gpu, pass, &out, &draws);
                }
                DELAY => {
                    let delay = Duration::from_millis(num("delay_ms", 0.0).clamp(0.0, 500.0) as u64);
                    // this frame's picture into the ring
                    let copy = take(&mut state.spare, device, size);
                    run(gpu, pass, &copy, &[Draw::copy(&current)]);
                    state.delayed.push_back((now, copy));
                    // the newest copy at least `delay` old; older ones go back to the spare ones
                    while state.delayed.len() > 1 && now.duration_since(state.delayed[1].0) >= delay {
                        if let Some((_, old)) = state.delayed.pop_front() {
                            state.spare.push(old);
                        }
                    }
                    while state.delayed.len() > MOST_DELAYED {
                        if let Some((_, old)) = state.delayed.pop_front() {
                            state.spare.push(old);
                        }
                    }
                    let (_, shown) = state.delayed.front()?;
                    run(gpu, pass, &out, &[Draw::copy(shown)]);
                }
                SCROLL => {
                    let dt = state.moved.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
                    state.moved = Some(now);
                    let (sx, sy) = (num("speed_x", 50.0) as f32, num("speed_y", 0.0) as f32);
                    let wrap = flag("loop", true);
                    state.scrolled.0 += sx * dt;
                    state.scrolled.1 += sy * dt;
                    if wrap {
                        state.scrolled.0 %= size.0.max(1) as f32;
                        state.scrolled.1 %= size.1.max(1) as f32;
                    }
                    let offset = (-state.scrolled.0 / size.0.max(1) as f32, -state.scrolled.1 / size.1.max(1) as f32);
                    run(gpu, pass, &out, &[Draw { offset, wrap, ..Draw::copy(&current) }]);
                }
                REACT => {
                    let track = e.settings.get("track").and_then(serde_json::Value::as_str).unwrap_or("");
                    let floor = num("floor_db", -40.0) as f32;
                    let floor = if floor < -1.0 { floor } else { -40.0 };
                    let amount = num("amount", 0.5).clamp(0.0, 1.0) as f32;
                    let db = serde_json::from_value::<Id>(serde_json::Value::String(track.to_string()))
                        .ok()
                        .and_then(|t| lightair_host::meters::meters().get(t))
                        .map(|c| {
                            let l = c.levels();
                            if l.age > 0.5 {
                                f32::NEG_INFINITY
                            } else {
                                l.peak.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                            }
                        })
                        .unwrap_or(f32::NEG_INFINITY);
                    let target = if db.is_finite() { ((db - floor) / -floor).clamp(0.0, 1.0) } else { 0.0 };
                    // up at once, down over about a fifth of a second
                    let dt = state.reacted.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
                    state.reacted = Some(now);
                    state.level = if target > state.level {
                        target
                    } else {
                        state.level + (target - state.level) * (dt * 6.0).min(1.0)
                    };
                    let k = state.level * amount;
                    let draw = match num("react", 0.0) as i64 {
                        // grows from its middle
                        0 => Draw { scale: 1.0 + 0.35 * k, ..Draw::copy(&current) },
                        1 => Draw { opacity: ((1.0 - amount) + k).clamp(0.0, 1.0), ..Draw::copy(&current) },
                        2 => Draw { gain: 1.0 + 1.5 * k, ..Draw::copy(&current) },
                        _ => {
                            state.seed = state.seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                            let a = (state.seed >> 16) as f32 / 65_536.0;
                            let b = (state.seed & 0xffff) as f32 / 65_536.0;
                            let r = 0.03 * size.0.min(size.1) as f32 * k;
                            let px = ((a - 0.5) * 2.0 * r, (b - 0.5) * 2.0 * r);
                            Draw {
                                offset: (-px.0 / size.0.max(1) as f32, -px.1 / size.1.max(1) as f32),
                                ..Draw::copy(&current)
                            }
                        }
                    };
                    run(gpu, pass, &out, &[draw]);
                }
                FACE_BLUR | AUTOFRAME => {
                    if state.watch.is_none() {
                        state.watch = Watch::new();
                    }
                    let picture = buffer.zip(self.pictures.get(&source.id)).map(|(b, n)| Which::of(b, *n));
                    let looked = match (state.watch.as_mut(), buffer) {
                        // (a picture drawn again, of a camera slower than the canvas or a screen
                        // standing still, was looked at already)
                        (Some(watch), Some(_)) if watch.covers(state.given.as_ref(), picture.as_ref()) => true,
                        // (Face blur looks at every picture; framing at some)
                        (Some(watch), Some(b)) if e.kind == FACE_BLUR || !blurs => {
                            let looks = watch.look(b, if e.kind == FACE_BLUR { 1 } else { 3 });
                            if looks {
                                state.given = picture;
                            }
                            looks
                        }
                        _ => false,
                    };
                    let watch = state.watch.as_ref();
                    let faces = watch.map(Watch::faces).unwrap_or_default();
                    bridge::set_face_seen(source.id, !faces.is_empty());
                    if e.kind == FACE_BLUR {
                        // (the Editor's: drawn alike)
                        use lightair_render::face_blur::{Hide, Look, Pass as Blur};
                        let look =
                            e.settings.as_object().map(Look::of).unwrap_or_else(|| Look::of(&Default::default()));
                        let blur = self.face_blur.get_or_insert_with(|| Blur::new(device, FORMAT));
                        let mut ready = None;
                        if let (Some(watch), Some(_)) = (watch, buffer) {
                            // it waits until its faces were looked for: a few hundredths of a second
                            let picture = take(&mut state.spare, device, size);
                            run(gpu, pass, &picture, &[Draw::copy(&current)]);
                            let needs = watch.given + u64::from(!looked);
                            state.held.retain(|h| (h.picture.width(), h.picture.height()) == size);
                            state.held.push_back(Held {
                                picture,
                                needs,
                                view,
                                taken: self.taken.get(&source.id).copied(),
                                drawn: self.drawing.get(&key).cloned(),
                            });
                            let done = watch.done();
                            let there = state.held.iter().take_while(|h| h.needs <= done).count();
                            let over = state.held.len().saturating_sub(MOST_HELD);
                            for _ in 0..there.saturating_sub(RUNS).max(over) {
                                state.spare.extend(state.held.pop_front().map(|h| h.picture));
                            }
                            ready = state.held.pop_front_if(|h| h.needs <= done);
                        }
                        if let Some(Held { picture, needs, view: [x, y, w, h], taken, drawn }) = ready {
                            let inside = |f: [f32; 4]| [(f[0] - x) / w, (f[1] - y) / h, f[2] / w, f[3] / h];
                            let hide = watch
                                .and_then(|w| w.around(needs))
                                .map_or(Hide::All, |f| Hide::Faces(f.into_iter().map(inside).collect(), look));
                            blur.draw(device, gpu.queue(), &picture, &out, &hide, 1.0);
                            state.spare.push(picture);
                            state.shown = Some(now);
                            state.shown_taken = taken;
                            state.shown_drawn = drawn;
                        } else if state.shown.is_none_or(|t| now.duration_since(t) > LOOK_LASTS) {
                            // none was looked at yet, or not for too long: all of it is hidden
                            state.shown = None;
                            state.shown_taken = None;
                            state.shown_drawn = None;
                            blur.draw(device, gpu.queue(), &current, &out, &Hide::All, 1.0);
                        }
                        // (else the last one shown stays)
                        self.showing.extend(state.shown_taken.map(|at| (source.id, at)));
                        self.drawn.extend(state.shown_drawn.clone().map(|d| (key, d)));
                    } else if watch.is_none() {
                        continue;
                    } else {
                        // the biggest face (the person in front)
                        let face = faces.into_iter().max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])));
                        let want = framing(face, num("shot", 1.0) as i64, num("max_zoom", 2.5).clamp(1.0, 4.0) as f32);
                        let speed = num("speed", 0.4).clamp(0.05, 1.0) as f32;
                        let dt = state.framed.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
                        state.framed = Some(now);
                        let view = state.view.get_or_insert([0.0, 0.0, 1.0, 1.0]);
                        // eases there; small moves inside a dead zone are left alone (no wobble)
                        let k = (dt * (0.6 + 4.0 * speed)).min(1.0);
                        let far = (0..4).map(|i| (want[i] - view[i]).abs()).fold(0.0f32, f32::max);
                        if far > 0.015 {
                            for (v, w) in view.iter_mut().zip(want) {
                                *v += (w - *v) * k;
                            }
                        }
                        let [x, y, w, h] = *view;
                        // the view's part of the picture, filling it
                        let draw = Draw {
                            scale: 1.0 / w.max(0.01),
                            offset: (x - 0.5 + 0.5 * w, y - 0.5 + 0.5 * h),
                            ..Draw::copy(&current)
                        };
                        run(gpu, pass, &out, &[draw]);
                    }
                }
                MASK => {
                    // no picture to cut to (yet): as it is
                    let Some(m) = mask_source(e).and_then(|id| masks.get(&id)) else { continue };
                    let draw = Draw {
                        mask: Some(m),
                        block: num("mode", 0.0) as f32,
                        style: if flag("invert", false) { 1.0 } else { 0.0 },
                        ..Draw::copy(&current)
                    };
                    run(gpu, pass, &out, &[draw]);
                }
                crate::post::MOTION | crate::post::AMBIENCE => {
                    let params = if e.kind == crate::post::MOTION {
                        crate::post::Params::motion(&e.settings)
                    } else {
                        crate::post::Params::ambience(&e.settings)
                    };
                    let Some(params) = params else { continue };
                    post.get_or_insert_with(|| crate::post::Post::new(device)).draw(gpu, &current, &out, &params);
                }
                crate::stickers::KIND | crate::stickers::LANDMARKS => {
                    let looks = crate::looks::analyses_faces(source);
                    let seen = state.faces.get_or_insert_with(Default::default).see(source.id, buffer, looks);
                    bridge::set_face_seen(source.id, seen.face.present);
                    let settings = (e.kind == crate::stickers::KIND).then_some(&e.settings);
                    // the animations' time, starting again every hour
                    let t = now.duration_since(*state.started.get_or_insert(now)).as_secs_f32() % 3600.0;
                    let art = stickers.get_or_insert_with(|| crate::stickers::Stickers::new(device));
                    let look = crate::stickers::Look { seen: &seen, settings, t, landmarks };
                    let drawn = art.draw(gpu, &current, &out, &look);
                    landmarks = false;
                    if !drawn {
                        continue;
                    }
                }
                _ => continue,
            }
            current = out;
        }
        Some(Shot { picture: Picture::Texture(current), size: shown_size, premultiplied: shot.premultiplied })
    }
}

/// A texture of `size` to draw into and sample.
fn texture(device: &wgpu::Device, size: (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("timed"),
        size: wgpu::Extent3d { width: size.0.max(1), height: size.1.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

/// A spare texture of `size`, or a new one.
fn take(spare: &mut Vec<wgpu::Texture>, device: &wgpu::Device, size: (u32, u32)) -> wgpu::Texture {
    spare.retain(|t| (t.width(), t.height()) == size);
    spare.pop().unwrap_or_else(|| texture(device, size))
}

/// Draws `draws` into `target`, in order, cleared first.
fn run(gpu: &Gpu, pass: &Pass, target: &wgpu::Texture, draws: &[Draw]) {
    let device = gpu.device();
    let view = target.create_view(&Default::default());
    let groups: Vec<wgpu::BindGroup> = draws
        .iter()
        .map(|d| {
            let values = [
                d.offset.0,
                d.offset.1,
                if d.wrap { 1.0 } else { 0.0 },
                d.opacity,
                d.scale,
                d.gain,
                0.0,
                0.0,
                if d.mask.is_some() { 2.0 } else { 0.0 },
                d.block,
                d.style,
                0.0,
            ];
            let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("timed"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            gpu.queue().write_buffer(&buffer, 0, &bytes);
            let from = d.from.create_view(&Default::default());
            let mask = d.mask.unwrap_or(d.from).create_view(&Default::default());
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("timed"),
                layout: &pass.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&from) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&pass.sampler) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&mask) },
                ],
            })
        })
        .collect();
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("timed"),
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
        for (d, group) in draws.iter().zip(&groups) {
            rp.set_pipeline(if d.over { &pass.over } else { &pass.copy });
            rp.set_bind_group(0, group, &[]);
            rp.draw(0..3, 0..1);
        }
    }
    gpu.queue().submit([encoder.finish()]);
}

#[cfg(test)]
mod tests;
