//! `editor.clip.key` (editor/api.rs): a key for a property at a moment on the timeline, with its
//! value and ease, or the key there taken away. The clip starts ten seconds in, so a key in the
//! clip's own time and one in the timeline's would differ.

use lightair_model::Id;
use lightair_render::keys::Ease;
use lightair_render::sequence::Clip;

use super::key_one;
use crate::editor::kit::prop_value;

fn clip() -> Clip {
    Clip::new(Id::new(), 10_000, 4_000)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn keys_with_values_hold_them_there_and_the_property_moves_between() {
    let mut c = clip();
    key_one(&mut c, "x", 10_000, false, Some(0.0), Some(Ease::Linear));
    key_one(&mut c, "x", 12_000, false, Some(200.0), None);

    let at = |t| prop_value(&c, "x", t);
    assert!(near(at(10_000), 0.0) && near(at(12_000), 200.0), "{} {}", at(10_000), at(12_000));
    assert!(near(at(11_000), 100.0), "halfway, at an even pace: {}", at(11_000));
    assert!(near(at(13_000), 200.0), "held after the last key: {}", at(13_000));
}

#[test]
fn removing_a_key_takes_only_that_one_away() {
    let mut c = clip();
    for (t, v) in [(10_000, 0.0), (11_000, 500.0), (12_000, 200.0)] {
        key_one(&mut c, "x", t, false, Some(v), Some(Ease::Linear));
    }

    key_one(&mut c, "x", 11_000, true, None, None);

    assert!(near(prop_value(&c, "x", 11_000), 100.0), "between the two left: {}", prop_value(&c, "x", 11_000));
    assert!(near(prop_value(&c, "x", 12_000), 200.0));
}

/// Volume has keys of its own (the clip's volume line): they're what `volume` keys.
#[test]
fn volume_keys_shape_the_clips_level() {
    let mut c = clip();
    key_one(&mut c, "volume", 10_000, false, Some(1.0), None);
    key_one(&mut c, "volume", 12_000, false, Some(0.0), None);

    assert!(near(c.volume_at(11_000), 0.5), "{}", c.volume_at(11_000));
    assert!(near(c.volume_at(13_000), 0.0), "{}", c.volume_at(13_000));
}
