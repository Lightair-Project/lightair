//! The Editor's tests (docs/plans/editor-parity.md, phase G): the edits under the timeline's
//! tools, the speed chips, the names undo and History give, the command keys, the Remote API's
//! keys, a track's look and the layouts track. Each works on a sequence made here, with made-up
//! media (no files are read).
//!
//! What needs a running Editor (its session is an entity of the window and reads the Studio,
//! which needs the engine) isn't reached from here: docs/plans/editor-parity-tests.md, Desktop.

mod commands;
mod guests;
mod layouts;
mod linked;
mod model;
mod more;
mod names;
mod raw_takes;
mod tracks;
mod trim;

use lightair_model::Id;
use lightair_render::sequence::{Clip, Media, MediaKind, Sequence};

/// A medium of `kind`, `ms` long, called `name` (no file behind it).
pub(super) fn medium(name: &str, kind: MediaKind, ms: u64) -> Media {
    let kind = match kind {
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::Image => "image",
        MediaKind::Composition => "composition",
    };
    serde_json::from_value(serde_json::json!({
        "id": Id::new(),
        "name": name,
        "kind": kind,
        "path": format!("/nowhere/{name}"),
        "duration_ms": ms,
        "width": 1920,
        "height": 1080,
    }))
    .expect("a medium")
}

/// An empty landscape sequence: track 0 for pictures, track 1 for sound.
pub(super) fn sequence() -> Sequence {
    Sequence::new((1920, 1080), 30)
}

pub(super) const PICTURE: usize = 0;
pub(super) const SOUND: usize = 1;

/// A clip of `media` on `track` at `start`, playing `in_ms..out_ms` of its file.
pub(super) fn put(s: &mut Sequence, track: usize, media: Id, start: u64, in_ms: u64, out_ms: u64) -> Id {
    let mut c = Clip::new(media, start, out_ms - in_ms);
    c.in_ms = in_ms;
    c.out_ms = out_ms;
    let id = c.id;
    s.tracks[track].clips.push(c);
    s.tracks[track].sort();
    id
}

/// Links clips, as a picture and its own sound are.
pub(super) fn link(s: &mut Sequence, clips: &[Id]) {
    let l = Id::new();
    for c in clips {
        s.clip_mut(*c).expect("a clip").link = Some(l);
    }
}

pub(super) fn clip(s: &Sequence, id: Id) -> &Clip {
    s.clip(id).expect("the clip is on the timeline")
}

/// A clip's place in short, for a failed assert: "2000–6000 ms, file 0–4000".
pub(super) fn span(c: &Clip) -> String {
    format!("{}–{} ms, file {}–{} at {}×", c.start_ms, c.end_ms(), c.in_ms, c.out_ms, c.speed)
}
