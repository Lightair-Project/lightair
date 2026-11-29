//! The trim tools (editor/trim.rs): ripple, roll, slip and slide, each worked out from the
//! timeline as it was when the drag began, linked clips going along unless ⌥ holds them.

use lightair_render::sequence::MediaKind;

use super::*;
use crate::editor::trim::{ripple, roll, slide, slip};

/// A long video to cut from (its length never limits the edits below unless said).
fn long() -> Id {
    medium("Take", MediaKind::Video, 60_000).id
}

#[test]
fn rippling_an_end_moves_every_later_clip_by_as_much() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 4_000, 4_000, 8_000);
    let c = put(&mut s, PICTURE, m, 10_000, 0, 2_000);
    let before = s.clone();

    ripple(&mut s, &before, a, false, 3_000, |_| None, false);

    assert_eq!(clip(&s, a).end_ms(), 3_000);
    assert_eq!(clip(&s, b).start_ms, 3_000, "the next clip closes up");
    assert_eq!(clip(&s, c).start_ms, 9_000, "a later clip keeps its gap");
}

#[test]
fn a_ripple_takes_the_linked_sound_and_the_sound_after_it_along() {
    let m = long();
    let music = medium("Music", MediaKind::Audio, 60_000).id;
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let own = put(&mut s, SOUND, m, 0, 0, 4_000);
    link(&mut s, &[a, own]);
    let later = put(&mut s, SOUND, music, 6_000, 0, 2_000);
    let before = s.clone();

    ripple(&mut s, &before, a, false, 3_000, |_| None, false);

    assert_eq!(clip(&s, own).end_ms(), 3_000, "its sound is trimmed with it");
    assert_eq!(clip(&s, later).start_ms, 5_000, "the sound after it moves up as much");
}

#[test]
fn rippling_a_start_edge_cuts_the_head_and_closes_up() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 4_000, 4_000, 8_000);
    let before = s.clone();

    ripple(&mut s, &before, a, true, 1_000, |_| None, false);

    let a = clip(&s, a);
    assert_eq!((a.start_ms, a.in_ms, a.end_ms()), (0, 1_000, 3_000), "stays put, its first second gone");
    assert_eq!(clip(&s, b).start_ms, 3_000);
}

#[test]
fn a_ripple_never_trims_a_clip_away() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 4_000, 4_000, 8_000);
    let before = s.clone();

    ripple(&mut s, &before, a, false, 0, |_| None, false);

    let (a, b) = (clip(&s, a), clip(&s, b));
    assert!(a.len_ms() > 0, "{}", span(a));
    assert_eq!(b.start_ms, a.end_ms(), "and the next clip still meets it");
}

/// A trim drag is worked out afresh from the timeline as it began: it doesn't add up as the
/// pointer moves, and it's undone by moving the pointer back.
#[test]
fn a_trim_drag_comes_back_when_the_pointer_does() {
    let (mut s, [_, mid, _]) = between();
    let before = s.clone();

    slide(&mut s, &before, mid, 500, |_| None, false);
    slide(&mut s, &before, mid, 1_000, |_| None, false);
    assert_eq!(clip(&s, mid).start_ms, 5_000, "where the pointer is, not the two moves added");
    slide(&mut s, &before, mid, 0, |_| None, false);
    assert_eq!(s, before);
}

#[test]
fn rippling_a_head_the_file_doesnt_have_opens_no_gap() {
    let m = long();
    let mut s = sequence();
    // shows its file from the very start: there's nothing before it to bring back
    let a = put(&mut s, PICTURE, m, 2_000, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 6_000, 4_000, 8_000);
    let before = s.clone();

    ripple(&mut s, &before, a, true, 1_000, |_| None, false);

    let (a, b) = (clip(&s, a), clip(&s, b));
    assert_eq!(b.start_ms, a.end_ms(), "a: {}, b: {}", span(a), span(b));
}

#[test]
fn rippling_an_end_stops_where_the_file_ends() {
    let short = medium("Short", MediaKind::Video, 4_000);
    let mut s = sequence();
    let a = put(&mut s, PICTURE, short.id, 0, 0, 4_000);
    let before = s.clone();

    ripple(&mut s, &before, a, false, 6_000, |c| (c.media == short.id).then_some(short.duration_ms), false);

    assert!(clip(&s, a).out_ms <= short.duration_ms, "{}", span(clip(&s, a)));
}

#[test]
fn rolling_a_cut_moves_it_and_keeps_both_outer_edges() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 4_000, 2_000, 6_000);
    let before = s.clone();

    roll(&mut s, &before, a, 5_000, |_| None, false);

    let (a, b) = (clip(&s, a), clip(&s, b));
    assert_eq!((a.start_ms, a.end_ms()), (0, 5_000));
    assert_eq!((b.start_ms, b.end_ms()), (5_000, 8_000));
    assert_eq!(b.in_ms, 3_000, "the next clip loses its first second, not its last");
}

#[test]
fn a_roll_stops_where_the_next_clip_has_no_more_file() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    // one second of its file before what it shows
    let b = put(&mut s, PICTURE, m, 4_000, 1_000, 5_000);
    let before = s.clone();

    roll(&mut s, &before, a, 2_000, |_| None, false);

    let (a, b) = (clip(&s, a), clip(&s, b));
    assert_eq!((a.end_ms(), b.start_ms, b.in_ms), (3_000, 3_000, 0), "a: {}, b: {}", span(a), span(b));
}

#[test]
fn a_roll_stops_where_the_clip_before_has_no_more_file() {
    let short = medium("Short", MediaKind::Video, 4_000);
    let mut s = sequence();
    let a = put(&mut s, PICTURE, short.id, 0, 0, 4_000);
    put(&mut s, PICTURE, long(), 4_000, 0, 4_000);
    let before = s.clone();

    roll(&mut s, &before, a, 5_000, |c| (c.media == short.id).then_some(short.duration_ms), false);

    assert!(clip(&s, a).out_ms <= short.duration_ms, "{}", span(clip(&s, a)));
}

#[test]
fn a_slide_stops_where_the_clip_before_has_no_more_file() {
    let short = medium("Short", MediaKind::Video, 4_000);
    let mut s = sequence();
    let prev = put(&mut s, PICTURE, short.id, 0, 0, 4_000);
    let mid = put(&mut s, PICTURE, long(), 4_000, 0, 2_000);
    put(&mut s, PICTURE, long(), 6_000, 6_000, 10_000);
    let before = s.clone();

    slide(&mut s, &before, mid, 1_000, |c| (c.media == short.id).then_some(short.duration_ms), false);

    let (p, m) = (clip(&s, prev), clip(&s, mid));
    assert!(p.out_ms <= short.duration_ms, "{}", span(p));
    assert_eq!(m.start_ms, p.end_ms(), "it still meets the clip before: {}", span(m));
}

/// A picture and its sound cut at the same place, each linked to its own.
fn cut_with_sound() -> (Sequence, [Id; 4]) {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let b = put(&mut s, PICTURE, m, 4_000, 4_000, 8_000);
    let a_sound = put(&mut s, SOUND, m, 0, 0, 4_000);
    let b_sound = put(&mut s, SOUND, m, 4_000, 4_000, 8_000);
    link(&mut s, &[a, a_sound]);
    link(&mut s, &[b, b_sound]);
    (s, [a, b, a_sound, b_sound])
}

#[test]
fn rolling_a_cut_rolls_its_sound_too() {
    let (mut s, [a, _, a_sound, b_sound]) = cut_with_sound();
    let before = s.clone();

    roll(&mut s, &before, a, 5_000, |_| None, false);

    assert_eq!(clip(&s, a_sound).end_ms(), 5_000);
    assert_eq!(clip(&s, b_sound).start_ms, 5_000);
}

/// ⌥ rolls only the side grabbed: the sound's cut moves after the picture's (an L cut).
#[test]
fn an_option_roll_moves_only_the_cut_grabbed() {
    let (mut s, [a, b, a_sound, b_sound]) = cut_with_sound();
    let before = s.clone();

    roll(&mut s, &before, a_sound, 5_000, |_| None, true);

    assert_eq!((clip(&s, a_sound).end_ms(), clip(&s, b_sound).start_ms), (5_000, 5_000), "the sound's cut moved");
    assert_eq!((clip(&s, a).end_ms(), clip(&s, b).start_ms), (4_000, 4_000), "the picture's stayed");
}

#[test]
fn slipping_keeps_a_clip_in_place_and_plays_later_in_its_file() {
    let m = long();
    let mut s = sequence();
    let a = put(&mut s, PICTURE, m, 0, 1_000, 5_000);
    let own = put(&mut s, SOUND, m, 0, 1_000, 5_000);
    link(&mut s, &[a, own]);
    let before = s.clone();

    slip(&mut s, &before, a, 2_000, |_| Some(60_000), false);

    for id in [a, own] {
        let c = clip(&s, id);
        assert_eq!((c.start_ms, c.end_ms(), c.in_ms), (0, 4_000, 3_000), "{}", span(c));
    }
}

#[test]
fn a_slip_stops_at_the_end_of_the_file() {
    let file = medium("Six seconds", MediaKind::Video, 6_000);
    let mut s = sequence();
    let a = put(&mut s, PICTURE, file.id, 0, 0, 4_000);
    let before = s.clone();

    slip(&mut s, &before, a, 5_000, |c| (c.media == file.id).then_some(file.duration_ms), false);

    let a = clip(&s, a);
    assert_eq!((a.in_ms, a.out_ms), (2_000, 6_000), "its last four seconds");
}

/// A clip between two others, touching both.
fn between() -> (Sequence, [Id; 3]) {
    let m = long();
    let mut s = sequence();
    let before = put(&mut s, PICTURE, m, 0, 0, 4_000);
    let mid = put(&mut s, PICTURE, medium("Middle", MediaKind::Video, 60_000).id, 4_000, 0, 2_000);
    let after = put(&mut s, PICTURE, m, 6_000, 6_000, 10_000);
    (s, [before, mid, after])
}

#[test]
fn sliding_a_clip_trims_its_neighbours_to_meet_it() {
    let (mut s, [prev, mid, next]) = between();
    let before = s.clone();

    slide(&mut s, &before, mid, 1_000, |_| None, false);

    let (p, m, n) = (clip(&s, prev), clip(&s, mid), clip(&s, next));
    assert_eq!((m.start_ms, m.end_ms(), m.in_ms), (5_000, 7_000, 0), "moved, its contents as they were");
    assert_eq!((p.start_ms, p.end_ms()), (0, 5_000), "the clip before reaches it");
    assert_eq!((n.start_ms, n.end_ms()), (7_000, 10_000), "the clip after starts later, ends where it did");
}

#[test]
fn a_slide_leaves_something_of_each_neighbour() {
    let (mut s, [_, mid, next]) = between();
    let before = s.clone();

    slide(&mut s, &before, mid, 10_000, |_| None, false);

    let (m, n) = (clip(&s, mid), clip(&s, next));
    assert!(n.len_ms() > 0, "{}", span(n));
    assert_eq!((n.start_ms, n.end_ms()), (m.end_ms(), 10_000), "m: {}, n: {}", span(m), span(n));
}
