//! The trim tools (docs/plans/editor-parity.md, phase E): ripple, roll, slip and slide, and J/L
//! cuts. Each drag works from the timeline as it was when the drag began (`drag_before`), so
//! however far the pointer goes, the edit is exact and comes back if the pointer does.
//!
//! - **Ripple:** an edge trimmed, and every later clip on its track (and its linked clips'
//!   tracks) moves by as much, so no gap opens or closes over another clip.
//! - **Roll:** the cut between two clips that touch moves: one gets longer, the other shorter.
//!   With ⌥ only the side grabbed rolls, its linked clips staying: a J or L cut (the sound
//!   starts before the picture, or carries on after it).
//! - **Slip:** the clip stays where it is; what part of its file plays moves.
//! - **Slide:** the clip moves between its neighbours, the one before it getting longer or
//!   shorter, and the one after it the other way, its own contents as they were.

use lightair_model::Id;
use lightair_render::sequence::Sequence;

/// A clip's length in its file (ms) for `ms` on the timeline.
fn in_file(speed: f32, ms: i64) -> i64 {
    (ms as f64 * speed.max(0.05) as f64).round() as i64
}

/// The clips linked with `clip` (itself too), unless `alone`.
fn group(s: &Sequence, clip: Id, alone: bool) -> Vec<Id> {
    if alone {
        vec![clip]
    } else {
        s.linked(clip)
            .into_iter()
            .chain(std::iter::once(clip))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// Ripple: `clip`'s start (or end) edge moved to `t`, later clips on the same tracks moved by as
/// much. From `before`, into `s`.
pub(super) fn ripple(s: &mut Sequence, before: &Sequence, clip: Id, start_edge: bool, t: u64, alone: bool) {
    *s = before.clone();
    let Some(c) = before.clip(clip).cloned() else { return };
    // how much it changes length: a start edge trimmed keeps the clip's place (what it lost or
    // gained comes off the clips after it)
    let delta: i64 = if start_edge { c.start_ms as i64 - t as i64 } else { t as i64 - c.end_ms() as i64 };
    let max_shrink = c.len_ms() as i64 - 100;
    let delta = delta.max(-max_shrink);
    for id in group(before, clip, alone) {
        let Some(g) = before.clip(id).cloned() else { continue };
        let Some((ti, _)) = before.find(id) else { continue };
        let old_end = g.end_ms();
        // its new length: from the file it has (in and out)
        let file_delta = in_file(g.speed, delta);
        if let Some(m) = s.clip_mut(id) {
            if start_edge {
                m.in_ms = (m.in_ms as i64 - file_delta).clamp(0, m.out_ms as i64 - 1) as u64;
            } else {
                m.out_ms = (m.out_ms as i64 + file_delta).max(m.in_ms as i64 + 1) as u64;
            }
        }
        // the later clips on its track, moved by what it changed (furthest first when moving
        // right, so none runs into another)
        let mut later: Vec<(Id, u64)> = before.tracks[ti]
            .clips
            .iter()
            .filter(|x| x.id != id && x.start_ms >= old_end)
            .map(|x| (x.id, x.start_ms))
            .collect();
        later.sort_by_key(|(_, at)| *at);
        if delta > 0 {
            later.reverse();
        }
        for (lid, at) in later {
            if let Some(m) = s.clip_mut(lid) {
                m.start_ms = (at as i64 + delta).max(0) as u64;
            }
        }
    }
    for tr in &mut s.tracks {
        tr.sort();
    }
}

/// Roll: the cut between `left` and the clip right after it moved to `t` (within what either
/// has in its file). Linked clips with a cut at the same moment roll too, unless `alone`.
pub(super) fn roll(s: &mut Sequence, before: &Sequence, left: Id, t: u64, alone: bool) {
    *s = before.clone();
    let Some(l) = before.clip(left).cloned() else { return };
    let cut = l.end_ms();
    for id in group(before, left, alone) {
        let Some(a) = before.clip(id).cloned() else { continue };
        if a.end_ms().abs_diff(cut) > 2 {
            continue;
        }
        let Some((ti, _)) = before.find(id) else { continue };
        let Some(b) = before.tracks[ti].clips.iter().find(|x| x.start_ms.abs_diff(cut) <= 2 && x.id != id).cloned()
        else {
            continue;
        };
        // as far as both have file for: the left clip's end, the right clip's start
        let lo = a.start_ms as i64 + 100;
        let hi = b.end_ms() as i64 - 100;
        let d = (t as i64).clamp(lo, hi) - cut as i64;
        let d = d.clamp(-(b.in_ms as f64 / b.speed.max(0.05) as f64) as i64, i64::MAX);
        if let Some(m) = s.clip_mut(a.id) {
            m.out_ms = (m.out_ms as i64 + in_file(a.speed, d)).max(m.in_ms as i64 + 1) as u64;
        }
        if let Some(m) = s.clip_mut(b.id) {
            m.start_ms = (b.start_ms as i64 + d).max(0) as u64;
            m.in_ms = (b.in_ms as i64 + in_file(b.speed, d)).max(0) as u64;
        }
    }
}

/// Slip: `clip` (and its linked clips) play `d` ms later in their files, staying where they are.
pub(super) fn slip(
    s: &mut Sequence,
    before: &Sequence,
    clip: Id,
    d: i64,
    media_len: impl Fn(Id) -> Option<u64>,
    alone: bool,
) {
    *s = before.clone();
    for id in group(before, clip, alone) {
        let Some(c) = before.clip(id).cloned() else { continue };
        let len = c.out_ms - c.in_ms;
        let file = media_len(c.media).unwrap_or(u64::MAX);
        let fd = in_file(c.speed, d);
        let new_in = (c.in_ms as i64 + fd).clamp(0, file.saturating_sub(len) as i64) as u64;
        if let Some(m) = s.clip_mut(id) {
            m.in_ms = new_in;
            m.out_ms = new_in + len;
        }
    }
}

/// Slide: `clip` (and its linked clips) moved by `d` between the clips either side, which
/// trim to meet it.
pub(super) fn slide(s: &mut Sequence, before: &Sequence, clip: Id, d: i64, alone: bool) {
    *s = before.clone();
    for id in group(before, clip, alone) {
        let Some(c) = before.clip(id).cloned() else { continue };
        let Some((ti, _)) = before.find(id) else { continue };
        let clips = &before.tracks[ti].clips;
        let prev =
            clips.iter().filter(|x| x.end_ms() <= c.start_ms + 2 && x.id != id).max_by_key(|x| x.end_ms()).cloned();
        let next =
            clips.iter().filter(|x| x.start_ms + 2 >= c.end_ms() && x.id != id).min_by_key(|x| x.start_ms).cloned();
        // as far as the neighbours can give or take (each kept at least 100 ms, within its file)
        let mut lo = -(c.start_ms as i64);
        let mut hi = i64::MAX;
        if let Some(p) = &prev {
            lo = lo.max(p.start_ms as i64 + 100 - c.start_ms as i64);
        }
        if let Some(n) = &next {
            hi = hi.min(n.end_ms() as i64 - 100 - c.end_ms() as i64);
            lo = lo.max(-((n.in_ms as f64 / n.speed.max(0.05) as f64) as i64));
        }
        let d = d.clamp(lo, hi.max(lo));
        if let Some(m) = s.clip_mut(id) {
            m.start_ms = (c.start_ms as i64 + d) as u64;
        }
        if let Some(p) = prev.filter(|p| p.end_ms().abs_diff(c.start_ms) <= 2)
            && let Some(m) = s.clip_mut(p.id)
        {
            m.out_ms = (p.out_ms as i64 + in_file(p.speed, d)).max(p.in_ms as i64 + 1) as u64;
        }
        if let Some(n) = next.filter(|n| n.start_ms.abs_diff(c.end_ms()) <= 2)
            && let Some(m) = s.clip_mut(n.id)
        {
            m.start_ms = (n.start_ms as i64 + d) as u64;
            m.in_ms = (n.in_ms as i64 + in_file(n.speed, d)).max(0) as u64;
        }
    }
    for tr in &mut s.tracks {
        tr.sort();
    }
}
