//! Keys on the timeline's clips (lightair-docs/lightair/docs/plans/clip-keys.md): a picture
//! clip's keys as white diamonds across the middle of its frames, picked ones in Lightair red,
//! moved along together or deleted; a sound clip's volume line as an envelope through its volume
//! keys, each segment between two bent as the mix plays it (`lightair_render::sequence::bend_curve`).

use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::{Clip, VolumeKey, bend_curve};

use super::EditSession;
use crate::ui::tok;

/// How near (px) a press must be to a key, a dot or a bend handle to take it.
pub(super) const KEY_REACH: f32 = 7.0;

/// What a property is called in a clip's header.
fn prop_name(p: &str) -> String {
    match p {
        "x" | "y" => "Position".into(),
        "scale" => "Scale".into(),
        "rotation" => "Rotation".into(),
        "opacity" => "Opacity".into(),
        "speed" => "Speed".into(),
        "volume" => "Volume".into(),
        p if p.starts_with("crop.") => "Crop".into(),
        p if p.starts_with("tilt.") => "3D".into(),
        p if p.starts_with("grade.") => "Colour".into(),
        p if p.starts_with("key.") => "Key".into(),
        p if p.starts_with("mask.") => "Mask".into(),
        p if p.starts_with("fx.") => "Effect".into(),
        p => {
            let mut c = p.chars();
            c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
        }
    }
}

/// What a clip's keys move ("Position, Scale"), and how many keys it has (its volume keys on
/// a sound track, its other keys on a picture's).
pub(super) fn keys_summary(c: &Clip, sound: bool) -> Option<(String, usize)> {
    if sound {
        return (!c.volume_keys.is_empty()).then(|| ("Volume".to_string(), c.volume_keys.len()));
    }
    let n = c.key_times().len();
    if n == 0 {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    if !c.keyframes.is_empty() {
        names.push("Position".into());
        names.push("Scale".into());
    }
    for p in c.anim.keys().filter(|p| !c.anim[*p].is_empty()) {
        let n = prop_name(p);
        if !names.contains(&n) {
            names.push(n);
        }
    }
    // the transform's first, in the Inspector's order; the rest as they come
    const ORDER: [&str; 5] = ["Position", "Scale", "Rotation", "Opacity", "3D"];
    names.sort_by_key(|n| ORDER.iter().position(|o| o == n).unwrap_or(ORDER.len()));
    Some((names.join(", "), n))
}

/// A diamond centred at (x, y), `half` from its centre to a corner.
fn diamond(window: &mut Window, origin: Point<Pixels>, x: f32, y: f32, half: f32, fill: Hsla) {
    let p = |dx: f32, dy: f32| point(origin.x + px(x + dx), origin.y + px(y + dy));
    let mut edge = PathBuilder::fill();
    let e = half + 1.5;
    edge.move_to(p(0.0, -e));
    edge.line_to(p(e, 0.0));
    edge.line_to(p(0.0, e));
    edge.line_to(p(-e, 0.0));
    edge.close();
    if let Ok(path) = edge.build() {
        window.paint_path(path, rgba(0x000000CC));
    }
    let mut body = PathBuilder::fill();
    body.move_to(p(0.0, -half));
    body.line_to(p(half, 0.0));
    body.line_to(p(0.0, half));
    body.line_to(p(-half, 0.0));
    body.close();
    if let Ok(path) = body.build() {
        window.paint_path(path, fill);
    }
}

/// A picture clip's keys: white diamonds at `xs` (px from the clip's left) across the middle
/// of its frames (`mid`), larger when the clip is picked, the picked keys in Lightair red.
pub(super) fn diamonds(xs: Vec<(f32, bool)>, mid: f32, large: bool) -> AnyElement {
    let half = if large { 5.0 } else { 4.0 };
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            for (x, picked) in &xs {
                diamond(window, b.origin, *x, mid, half, if *picked { tok::live() } else { gpui_kit::white() });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// A sound clip's volume envelope as drawn: the line (sampled every few px), its keys' dots
/// and each sloped segment's bend handle, in px from the clip's left and top.
pub(super) struct Envelope {
    pub line: Vec<(f32, f32)>,
    pub dots: Vec<(f32, f32)>,
    pub handles: Vec<(usize, f32, f32)>,
}

/// The level `v` (0..2) as a y in a sound clip (under its header, in the part `body` tall).
pub(super) fn level_y(v: f32, head: f32, body: f32) -> f32 {
    head + (1.0 - v.clamp(0.0, 2.0) / 2.0) * body
}

/// The envelope of `c`, `width` px wide at `pps`, under a header `head` tall in a part `body` tall; its
/// line only from `seen.0` to `seen.1` (px along the clip: what the timeline shows of it).
pub(super) fn envelope(c: &Clip, width: f32, pps: f32, head: f32, body: f32, seen: (f32, f32)) -> Envelope {
    let y = |v: f32| level_y(v, head, body);
    let at = |x: f32| c.start_ms + (x.max(0.0) / pps * 1000.0) as u64;
    let mut line: Vec<(f32, f32)> = Vec::new();
    // (a level that stays is one stretch of line, not a point every few px)
    let mut add = |q: (f32, f32)| {
        if let [.., a, b] = line[..]
            && a.1 == b.1
            && b.1 == q.1
        {
            line.pop();
        }
        line.push(q);
    };
    let mut x = (seen.0.max(0.0) / 3.0).floor() * 3.0;
    let to = seen.1.min(width);
    while x < to {
        add((x, y(c.volume_at(at(x)))));
        x += 3.0;
    }
    let to = to.max(0.0);
    add((to, y(c.volume_at(at(to).min(c.end_ms().saturating_sub(1))))));
    let kx = |k: &VolumeKey| k.at_ms as f32 / 1000.0 * pps;
    let dots = c.volume_keys.iter().map(|k| (kx(k), y(k.volume))).collect();
    let handles = c
        .volume_keys
        .windows(2)
        .enumerate()
        .filter(|(_, w)| (y(w[0].volume) - y(w[1].volume)).abs() > 1.0)
        .map(|(i, w)| {
            let v = w[0].volume + (w[1].volume - w[0].volume) * bend_curve(0.5, w[0].bend);
            (i, (kx(&w[0]) + kx(&w[1])) / 2.0, y(v))
        })
        .collect();
    Envelope { line, dots, handles }
}

/// The envelope drawn: its line, and on the picked clip its dots and bend handles (small dots
/// otherwise).
pub(super) fn envelope_canvas(env: Envelope, picked: bool, fill: Hsla) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let o = b.origin;
            let p = |(x, y): (f32, f32)| point(o.x + px(x), o.y + px(y));
            if env.line.len() > 1 {
                let mut path = PathBuilder::stroke(px(1.5));
                path.move_to(p(env.line[0]));
                for q in &env.line[1..] {
                    path.line_to(p(*q));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgba(0xFFFFFFE6));
                }
            }
            let r = if picked { 4.0 } else { 2.5 };
            for (x, y) in &env.dots {
                if picked {
                    window.paint_quad(fill_rounded(*x, *y, r + 1.0, o, rgba(0x111111FF).into()));
                }
                window.paint_quad(fill_rounded(*x, *y, r, o, gpui_kit::white()));
            }
            if picked {
                for (_, x, y) in &env.handles {
                    window.paint_quad(fill_rounded(*x, *y, 4.5, o, gpui_kit::white()));
                    window.paint_quad(fill_rounded(*x, *y, 3.0, o, fill));
                }
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

fn fill_rounded(x: f32, y: f32, r: f32, o: Point<Pixels>, colour: Hsla) -> PaintQuad {
    gpui_kit::fill(Bounds::new(point(o.x + px(x - r), o.y + px(y - r)), size(px(r * 2.0), px(r * 2.0))), colour)
        .corner_radii(px(r))
}

impl EditSession {
    /// The picked keys of `clip` (ms from its start).
    pub(super) fn picked_keys(&self, clip: Id) -> &[u64] {
        self.key_pick.as_ref().filter(|(c, _)| *c == clip).map_or(&[], |(_, k)| k.as_slice())
    }

    /// A press on `clip`'s key at `at` (ms from its start): picked (⇧: added to the pick, or
    /// taken out of it), the playhead there.
    pub(super) fn pick_key(&mut self, clip: Id, at: u64, add: bool, cx: &mut Context<Self>) {
        let mut keys = if add { self.picked_keys(clip).to_vec() } else { Vec::new() };
        match keys.iter().position(|k| k.abs_diff(at) < 40) {
            Some(i) if add => {
                keys.remove(i);
            }
            Some(_) => {}
            None => keys.push(at),
        }
        self.key_pick = Some((clip, keys));
        if let Some(start) = self.seq().and_then(|s| s.clip(clip)).map(|c| c.start_ms) {
            self.seek(start + at, cx);
        }
        cx.notify();
    }

    /// The picked keys moved along by `delta` ms from where the drag began (the clip as it was
    /// then), kept inside the clip.
    pub(super) fn drag_picked_keys(&mut self, clip: Id, delta: i64) {
        let Some(from) = self.key_drag_from.clone() else { return };
        let picked: Vec<u64> = self.picked_keys(clip).to_vec();
        let len = from.len_ms() as i64;
        let shift = |at: u64| -> u64 {
            if picked.iter().any(|p| p.abs_diff(at) < 40) { (at as i64 + delta).clamp(0, len) as u64 } else { at }
        };
        let mut moved = from.clone();
        moved.migrate_keyframes();
        for keys in moved.anim.values_mut() {
            for k in keys.iter_mut() {
                k.at_ms = shift(k.at_ms);
            }
            keys.sort_by_key(|k| k.at_ms);
        }
        if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
            c.anim = moved.anim;
            c.keyframes = moved.keyframes;
            c.transform = moved.transform;
        }
        self.after_drag_change();
    }

    /// The drag of picked keys over: the pick follows them.
    pub(super) fn end_key_drag(&mut self, clip: Id, delta: i64) {
        let len = self.key_drag_from.as_ref().map_or(0, |c| c.len_ms()) as i64;
        if let Some((c, keys)) = self.key_pick.as_mut()
            && *c == clip
        {
            for k in keys.iter_mut() {
                *k = (*k as i64 + delta).clamp(0, len) as u64;
            }
        }
        self.key_drag_from = None;
    }

    /// Delete (⌫) with keys picked: they're taken away, one step to undo. False when none are.
    pub(super) fn delete_picked_keys(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((clip, keys)) = self.key_pick.take().filter(|(_, k)| !k.is_empty()) else { return false };
        let Some(start) = self.seq().and_then(|s| s.clip(clip)).map(|c| c.start_ms) else { return false };
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    c.migrate_keyframes();
                    let props: Vec<String> = c.anim.keys().cloned().collect();
                    for at in &keys {
                        for p in &props {
                            if c.keys_of(p).iter().any(|k| k.at_ms.abs_diff(*at) < 40) {
                                super::kit::toggle_prop(c, p, start + at);
                            }
                        }
                    }
                }
            },
            cx,
        );
        true
    }

    /// A double-click on a sound clip's volume line at `at` (ms from its start): a key there,
    /// at the line's level.
    pub(super) fn add_volume_key(&mut self, clip: Id, at: u64, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    let at = at.min(c.len_ms());
                    let volume = c.volume_at(c.start_ms + at);
                    if c.volume_keys.is_empty() {
                        // the line was flat at its volume: two keys at its ends hold it there
                        c.volume_keys.push(VolumeKey { at_ms: 0, volume, bend: 0.0 });
                        c.volume_keys.push(VolumeKey { at_ms: c.len_ms(), volume, bend: 0.0 });
                    }
                    if !c.volume_keys.iter().any(|k| k.at_ms.abs_diff(at) < 40) {
                        c.volume_keys.push(VolumeKey { at_ms: at, volume, bend: 0.0 });
                        c.volume_keys.sort_by_key(|k| k.at_ms);
                    }
                }
            },
            cx,
        );
    }

    /// A double-click on a volume key's dot: it goes (the last one leaves the volume it had).
    pub(super) fn remove_volume_key(&mut self, clip: Id, index: usize, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip)
                    && index < c.volume_keys.len()
                {
                    let gone = c.volume_keys.remove(index);
                    if c.volume_keys.len() <= 1 {
                        c.volume = c.volume_keys.first().map_or(gone.volume, |k| k.volume);
                        c.volume_keys.clear();
                    }
                }
            },
            cx,
        );
    }

    /// A double-click on a bend handle: its segment straight again.
    pub(super) fn straighten(&mut self, clip: Id, index: usize, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(k) = s.clip_mut(clip).and_then(|c| c.volume_keys.get_mut(index)) {
                    k.bend = 0.0;
                }
            },
            cx,
        );
    }
}
