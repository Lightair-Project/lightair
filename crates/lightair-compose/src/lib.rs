//! Web compositions for the Editor (HyperFrames-compatible HTML), rendered frame-exact by
//! Lightair's own Chromium (docs/plans/editor-compositions.md, §3.3).
//!
//! - [`runtime.js`](server::RUNTIME_JS) makes a page a pure function of film time: time faked,
//!   randomness seeded, every animation seeked, media fed by Lightair, frames held until what
//!   they show has loaded.
//! - A local server ([`server`]) serves a composition's folder with the runtime put in, the
//!   bundled fonts and its videos' frames.
//! - [`Renderer`] steps pages frame by frame and knows which paint holds which frame
//!   ([`engine`]); [`FrameCache`] keeps frames on disk.
//!
//! Threading: Chromium runs on the thread that calls [`lightair_web::pump`] (the main thread;
//! [`pump_until`] for programs without a loop of their own). Everything else here blocks the
//! thread that calls it until its frame is painted, so call it from any thread but that one.

pub mod cache;
pub mod engine;
pub mod fonts;
pub mod render;
pub mod server;
pub mod source;
pub mod video;

pub use cache::FrameCache;
pub use engine::{Error, Frame, Info, Pending, Renderer, Spec, default_epoch, pump_until};
pub use lightair_composition as composition;
pub use render::{bake, composition_media, composition_project, render_main};
pub use source::{CompositionSource, forget};
