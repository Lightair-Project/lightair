//! A picture and its own sound stay in step: a speed chip sets both, a split splits both and
//! keeps each half linked to its own.

use lightair_render::sequence::MediaKind;

use super::*;
use crate::editor::EditSession;
use crate::editor::kit::{set_prop, toggle_prop};
use crate::editor::tools::split_together;

/// A four-second clip with its own sound under it, linked.
fn with_sound(s: &mut Sequence) -> (Id, Id) {
    let m = medium("Interview", MediaKind::Video, 60_000).id;
    let picture = put(s, PICTURE, m, 0, 0, 4_000);
    let sound = put(s, SOUND, m, 0, 0, 4_000);
    link(s, &[picture, sound]);
    (picture, sound)
}

#[test]
fn a_speed_chip_sets_one_speed_for_a_picture_and_its_sound_and_drops_the_ramp() {
    let mut s = sequence();
    let (picture, sound) = with_sound(&mut s);
    // a ramp on the picture: 1× at its start, 3× two seconds in
    let c = s.clip_mut(picture).unwrap();
    toggle_prop(c, "speed", 0);
    set_prop(c, "speed", 2_000, 3.0);
    assert!(!c.keys_of("speed").is_empty());

    assert!(EditSession::one_speed(&mut s, &[picture, sound], 2.0));

    for id in [picture, sound] {
        let c = clip(&s, id);
        assert_eq!((c.speed, c.len_ms()), (2.0, 2_000), "{}", span(c));
        assert!(c.keys_of("speed").is_empty(), "no ramp left: {}", span(c));
    }
}

#[test]
fn a_speed_that_would_run_into_the_next_clip_changes_neither() {
    let mut s = sequence();
    let (picture, sound) = with_sound(&mut s);
    // room for the picture to slow down, but not for its sound
    put(&mut s, SOUND, medium("Music", MediaKind::Audio, 60_000).id, 5_000, 0, 2_000);
    let before = s.clone();

    assert!(!EditSession::one_speed(&mut s, &[picture, sound], 0.5));
    assert_eq!(s, before, "the picture didn't go slow without its sound");
}

#[test]
fn splitting_a_picture_with_its_sound_keeps_each_half_linked_to_its_own() {
    let mut s = sequence();
    let (picture, sound) = with_sound(&mut s);

    split_together(&mut s, &[picture, sound], 1_500);

    let right_of = |track: usize| s.tracks[track].clips.iter().find(|c| c.start_ms == 1_500).expect("a right half").id;
    let (right, right_sound) = (right_of(PICTURE), right_of(SOUND));
    let sorted = |mut v: Vec<Id>| {
        v.sort();
        v
    };
    assert_eq!(sorted(s.linked(picture)), sorted(vec![picture, sound]), "the left halves together");
    assert_eq!(
        sorted(s.linked(right)),
        sorted(vec![right, right_sound]),
        "the right halves together, apart from the left"
    );
}
