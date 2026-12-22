//! Lightair's own pointer and its follow-zoom, drawn by the compositor on the screens it
//! captures: a screen object's look, or its source's drawn pointer effect.
//!
//! - **The state.** The pointer's state (followed on a spring, tilted, faded, its shape, the
//!   clicks, the follow-zoom's camera) is `lightair_host::pointer::Pointer`; each canvas's
//!   compositor keeps one per object it draws a pointer on ([`Pointers::begin`]), stepped every
//!   frame it's drawn. One capture is drawn as each object looks: in a transition the scene going
//!   and the scene coming each have their own.
//! - **Shared while alike.** Objects showing one source with the same look share a state (and
//!   its texture): the same scene twice costs one pass. An object whose look changes gets its own
//!   from there on, going on from where the zoom and the pointer are; so does one that comes on
//!   while its source is shown with another look, so a switch never starts a zoom over.
//! - **The pass** is `lightair_render::screen_draw`'s, into a texture of the state's own: the one
//!   the Editor draws a raw take's screens with.
//! - **Last.** The look comes last, after the source's effects. The compositor draws a pointer
//!   on every object that has one, with other effects or not.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use lightair_engine::gpu::Gpu;
use lightair_host::bridge;
use lightair_host::pointer::{Pointer, Style};
use lightair_host::show::{PointerDrawn, ScreenDrawn};
use lightair_model::{Id, Source};
use lightair_render::media::Picture;
use lightair_render::scene::Shot;
use lightair_render::screen_draw::{Painter, SystemPicture, WHOLE};

/// The pointer of one object, or of several that look alike, in this compositor: its state, when
/// it was last stepped, and the texture its pictures are drawn into.
struct Drawn {
    source: Id,
    pointer: Pointer,
    ticked: Instant,
    target: Option<wgpu::Texture>,
    /// An object on air has it: the badge counts it.
    on_air: bool,
    /// The frame it was last drawn in, and its picture there (`None`: nothing to draw).
    frame: u64,
    shot: Option<Shot>,
    /// What it showed of the capture then, and where its pointer was (`ScreenDrawn`'s).
    view: (f32, f32, f32, f32),
    at: Option<PointerDrawn>,
    /// What the effects that work across frames keep theirs by (`crate::timed`).
    key: Id,
}

/// The pointers one compositor draws.
#[derive(Default)]
pub(crate) struct Pointers {
    painter: Painter,
    /// By a number of their own, never used again.
    states: HashMap<usize, Drawn>,
    /// Each object's.
    of: HashMap<Id, usize>,
    /// Counts the frames ([`Pointers::begin`]).
    frame: u64,
}

/// A pointer to draw on an object: the object, its source, how it looks, and whether it's on air.
pub(crate) struct Wanted {
    pub(crate) object: Id,
    pub(crate) source: Id,
    pub(crate) style: Style,
    pub(crate) on_air: bool,
}

/// Whether `source` has an enabled picture effect other than the drawn pointer.
pub(crate) fn has_other_effects(source: &Source) -> bool {
    source.effects.iter().any(|e| e.enabled && !e.kind.starts_with("audio.") && !is_pointer(e))
}

/// Whether `e` is the drawn pointer effect (the compositor draws it with the source's pointer).
pub(crate) fn is_pointer(e: &lightair_model::Effect) -> bool {
    e.kind == lightair_host::pointer::KIND || e.kind == lightair_model::catalog::OLD_POINTER_KIND
}

impl Pointers {
    /// A new frame, with these pointers: each object keeps its own, a new one goes on from its
    /// source's where that's shown already, and those no longer wanted are let go.
    pub(crate) fn begin(&mut self, wanted: &[Wanted]) {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        self.frame += 1;
        for w in wanted {
            let mine =
                self.of.get(&w.object).copied().filter(|n| self.states.get(n).is_some_and(|s| s.source == w.source));
            if let Some(n) = mine
                && let Some(state) = self.states.get(&n)
            {
                if *state.pointer.look() == w.style {
                    continue;
                }
                // (one that now looks like another, and is where it is: shared again)
                let at = state.pointer.zoom_progress();
                let same = |s: &Drawn| {
                    s.source == w.source
                        && *s.pointer.look() == w.style
                        && (s.pointer.zoom_progress() - at).abs() < 0.005
                };
                if let Some((other, _)) = self.states.iter().find(|(_, s)| same(s)) {
                    self.of.insert(w.object, *other);
                    continue;
                }
                let Some(state) = self.states.get_mut(&n) else { continue };
                if self.of.values().filter(|o| **o == n).count() == 1 {
                    state.pointer.set_look(w.style);
                    continue;
                }
            }
            // where to go on from: its own, else its source's, one that looks the same first
            // (shared), then the one on air
            let from = mine.or_else(|| {
                let alike = |s: &Drawn| (*s.pointer.look() == w.style, s.on_air);
                self.states
                    .iter()
                    .filter(|(_, s)| s.source == w.source)
                    .max_by_key(|(n, s)| (alike(s), **n))
                    .map(|(n, _)| *n)
            });
            let from = from.and_then(|n| Some((n, self.states.get(&n)?)));
            if let Some((n, _)) = from.filter(|(_, s)| *s.pointer.look() == w.style) {
                self.of.insert(w.object, n);
                continue;
            }
            let (pointer, ticked) = match from {
                Some((_, s)) => (s.pointer.fork(w.style), s.ticked),
                None => (Pointer::new(w.style), Instant::now()),
            };
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let state = Drawn {
                source: w.source,
                pointer,
                ticked,
                target: None,
                on_air: false,
                frame: 0,
                shot: None,
                view: WHOLE,
                at: None,
                key: Id::new(),
            };
            self.states.insert(n, state);
            self.of.insert(w.object, n);
        }
        self.of.retain(|object, _| wanted.iter().any(|w| w.object == *object));
        let of = &self.of;
        self.states.retain(|n, state| {
            state.on_air = wanted.iter().any(|w| w.on_air && of.get(&w.object) == Some(n));
            let kept = of.values().any(|o| o == n);
            if !kept {
                lightair_host::pointer::report_zoom(badge_key(*n), None);
            }
            kept
        });
    }

    /// How far in `object`'s zoom is (0 to 1), as last drawn.
    pub(crate) fn zoomed(&self, object: Id) -> f32 {
        self.state_of(object).map_or(0.0, |s| s.pointer.zoom_progress())
    }

    /// What was last drawn of `object`.
    pub(crate) fn drawn(&self, object: Id) -> Option<ScreenDrawn> {
        let s = self.state_of(object).filter(|s| s.frame > 0)?;
        Some(ScreenDrawn { object, source: s.source, on_air: s.on_air, view: s.view, pointer: s.at.clone() })
    }

    /// The key the effects that work across frames keep `object`'s by: objects that share a
    /// pointer share it.
    pub(crate) fn key(&self, object: Id) -> Option<Id> {
        self.state_of(object).map(|s| s.key)
    }

    /// Every key in use.
    pub(crate) fn keys(&self) -> impl Iterator<Item = Id> {
        self.states.values().map(|s| s.key)
    }

    fn state_of(&self, object: Id) -> Option<&Drawn> {
        self.states.get(self.of.get(&object)?)
    }

    /// `object`'s picture of `source` (`buffer`, one of Lightair's BGRA pictures) with its pointer
    /// drawn over it, zoomed as the pointer's camera is. `None` when there's nothing to draw over
    /// it (not zoomed, no pointer showing) or the GPU couldn't: draw the picture as it is.
    pub(crate) fn draw(&mut self, gpu: &Gpu, object: Id, source: &Source, buffer: &bridge::Buffer) -> Option<Shot> {
        let n = *self.of.get(&object)?;
        let frame = self.frame;
        let state = self.states.get_mut(&n)?;
        if state.frame != frame {
            state.frame = frame;
            state.shot = None;
            let shot = self.paint(gpu, n, source, buffer);
            self.states.get_mut(&n)?.shot = shot;
        }
        self.states.get(&n)?.shot.clone()
    }

    fn paint(&mut self, gpu: &Gpu, n: usize, source: &Source, buffer: &bridge::Buffer) -> Option<Shot> {
        let size = crate::buffer_gpu::size(buffer);
        let now = Instant::now();
        let drawn = self.states.get_mut(&n)?;
        let style = *drawn.pointer.look();
        let dt = now.duration_since(drawn.ticked).as_secs_f32().max(1e-3);
        drawn.ticked = now;
        drawn.pointer.tick(dt, size, || lightair_host::pointer::frame_of(source));
        let zoom = drawn.pointer.zoom().filter(|_| drawn.on_air && style.badge());
        lightair_host::pointer::report_zoom(badge_key(n), zoom);
        let drawing = drawn.pointer.drawing(size);
        drawn.view = drawing.view.unwrap_or(WHOLE);
        drawn.at = drawing.pointer().map(|p| PointerDrawn {
            at: (p.at.0 / size.0.max(1) as f32, p.at.1 / size.1.max(1) as f32),
            opacity: p.opacity,
            tilt: drawn.pointer.tilt(),
            shape: drawn.pointer.shape(),
            picture: drawn.pointer.picture().filter(|_| p.art == lightair_render::screen_draw::Art::System).cloned(),
        });
        if drawing.is_none() {
            return None;
        }
        let device = gpu.device();
        let picture = crate::buffer_gpu::sampled(device, buffer)?;
        let system = drawn.pointer.picture().map(|p| SystemPicture {
            rgba: &p.rgba,
            side: lightair_host::pointer::system_side(),
            serial: p.serial,
        });
        let target = &mut drawn.target;
        let target =
            self.painter.paint(device, gpu.queue(), &picture, size, &drawing, style.color(), system, target)?;
        Some(Shot { picture: Picture::Texture(target), size, premultiplied: true })
    }
}

/// The key pointer `n` reports its zoom under, for the badge.
fn badge_key(n: usize) -> usize {
    // (filters report by address: an odd number never collides with one)
    n << 1 | 1
}

