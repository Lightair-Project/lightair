//! A track's look through the Remote API (`editor.track.set`): its colour however it's named,
//! a video track's opacity and blend mode over what's below, and its name.

use lightair_render::sequence::{BlendMode, MediaKind, Project, Track};
use serde_json::json;

use super::model::{call, ok};
use super::*;
use crate::editor::model::Model;

/// A project with a picture on track 0 and its sound on track 1.
fn model() -> Model {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let m = medium("Talk", MediaKind::Video, 10_000);
    let s = &mut p.canvases[0].sequence;
    put(s, PICTURE, m.id, 0, 0, 4_000);
    put(s, SOUND, m.id, 0, 0, 4_000);
    p.media.push(m);
    Model::with_project(None, p)
}

fn track(m: &Model, i: usize) -> &Track {
    &m.seq().expect("a canvas").tracks[i]
}

#[test]
fn a_tracks_colour_is_taken_as_a_number_a_hex_string_or_a_palette_name() {
    let mut m = model();
    let (name, named) = crate::mixer::STRIP_COLOURS[2];

    ok(call(&mut m, "editor.track.set", json!({"track": 0, "colour": 0x123456})));
    assert_eq!(track(&m, 0).colour, Some(0x123456));
    ok(call(&mut m, "editor.track.set", json!({"track": 0, "colour": "#A1B2C3"})));
    assert_eq!(track(&m, 0).colour, Some(0xA1B2C3));
    ok(call(&mut m, "editor.track.set", json!({"track": 0, "colour": name.to_lowercase()})));
    assert_eq!(track(&m, 0).colour, Some(named), "{name}, whatever its case");
    let r = ok(call(&mut m, "editor.track.set", json!({"track": 0, "colour": null})));
    assert_eq!((track(&m, 0).colour, &r["colour"]), (None, &json!(null)), "null: back to its kind's");
}

#[test]
fn a_colour_that_isnt_one_is_refused_and_changes_nothing() {
    let mut m = model();
    ok(call(&mut m, "editor.track.set", json!({"track": 0, "colour": "#102030"})));

    let r = call(&mut m, "editor.track.set", json!({"track": 0, "colour": "mauvish", "name": "Cam"}));

    assert!(r.as_ref().is_err_and(|e| e.starts_with("invalid:") && e.contains("mauvish")), "{r:?}");
    assert_eq!((track(&m, 0).colour, track(&m, 0).name.as_deref()), (Some(0x102030), None));
}

#[test]
fn a_video_tracks_opacity_stays_between_none_and_whole() {
    let mut m = model();

    let r = ok(call(&mut m, "editor.track.set", json!({"track": 0, "opacity": 0.4})));
    assert_eq!(r["opacity"].as_f64().map(|o| (o * 100.0).round()), Some(40.0), "{r}");
    let r = ok(call(&mut m, "editor.track.set", json!({"track": 0, "opacity": 3.0})));
    assert_eq!(r["opacity"], json!(1.0), "{r}");
    assert_eq!(track(&m, 0).opacity.unwrap_or(1.0), 1.0, "whole: as if never set");
    let r = ok(call(&mut m, "editor.track.set", json!({"track": 0, "opacity": -1.0})));
    assert_eq!(r["opacity"], json!(0.0), "{r}");
}

#[test]
fn a_tracks_blend_mode_is_found_by_name_and_an_unknown_one_refused() {
    let mut m = model();

    let r = ok(call(&mut m, "editor.track.set", json!({"track": 0, "blend": "screen"})));
    assert_eq!(track(&m, 0).blend, BlendMode::Screen, "{r}");
    let bad = call(&mut m, "editor.track.set", json!({"track": 0, "blend": "glow"}));
    assert!(bad.as_ref().is_err_and(|e| e.starts_with("invalid:") && e.contains("glow")), "{bad:?}");
    assert_eq!(track(&m, 0).blend, BlendMode::Screen, "unchanged");
}

#[test]
fn a_track_is_named_and_an_empty_name_gives_it_back_its_own() {
    let mut m = model();
    let shown = |m: &mut Model| ok(call(m, "editor.timeline.get", json!({})))["tracks"][0]["name"].clone();
    let own = shown(&mut m);

    ok(call(&mut m, "editor.track.set", json!({"track": 0, "name": "  Cam A  "})));
    assert_eq!(shown(&mut m), json!("Cam A"), "trimmed");
    ok(call(&mut m, "editor.track.set", json!({"track": 0, "name": " "})));
    assert_eq!(shown(&mut m), own, "named for what's on it again");
}

#[test]
fn a_tracks_colour_opacity_blend_and_name_set_together_are_one_undo_step() {
    let mut m = model();
    let before = track(&m, 0).clone();

    ok(call(
        &mut m,
        "editor.track.set",
        json!({"track": 0, "colour": "#FF0000", "opacity": 0.5, "blend": "multiply", "name": "Overlay"}),
    ));
    m.step_back(true).expect("a step");

    assert_eq!(track(&m, 0), &before, "all of it undone at once");
}
