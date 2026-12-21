//! The layouts track through the Remote API (`editor.layouts.*`): stretches never overlap, stay
//! in time order, name their cameras by letter, and follow the speaker when asked (or when a
//! layout of your own has a Speaker slot).

use lightair_render::edit::{CustomLayout, CustomSlot, SlotShape, SlotShows};
use lightair_render::sequence::{MediaKind, Project};
use serde_json::{Value, json};

use super::model::{call, ok};
use super::*;
use crate::editor::model::Model;

/// A project with a picture on track 0 and its sound on track 1, 20 s long.
fn model_with(more: impl FnOnce(&mut Project)) -> Model {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let m = medium("Cams", MediaKind::Video, 20_000);
    let s = &mut p.canvases[0].sequence;
    put(s, PICTURE, m.id, 0, 0, 20_000);
    put(s, SOUND, m.id, 0, 0, 20_000);
    p.media.push(m);
    more(&mut p);
    Model::with_project(None, p)
}

fn model() -> Model {
    model_with(|_| {})
}

/// The stretches as `editor.layouts.list` gives them: (start, end) each, in its order.
fn spans(m: &mut Model) -> Vec<(u64, u64)> {
    ok(call(m, "editor.layouts.list", json!({})))["layouts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["start_ms"].as_u64().unwrap(), l["end_ms"].as_u64().unwrap()))
        .collect()
}

fn add(m: &mut Model, p: Value) -> Value {
    ok(call(m, "editor.layouts.add", p))
}

#[test]
fn a_stretch_over_another_is_refused_and_one_beside_it_is_not() {
    let mut m = model();
    add(&mut m, json!({"start_ms": 2_000, "end_ms": 6_000, "kind": "duo"}));

    let over = call(&mut m, "editor.layouts.add", json!({"start_ms": 5_000, "end_ms": 8_000, "kind": "pip"}));
    assert!(over.as_ref().is_err_and(|e| e.starts_with("invalid:")), "{over:?}");
    assert_eq!(spans(&mut m), [(2_000, 6_000)], "nothing added");

    add(&mut m, json!({"start_ms": 6_000, "end_ms": 8_000, "kind": "pip"}));
    assert_eq!(spans(&mut m), [(2_000, 6_000), (6_000, 8_000)], "touching ends aren't an overlap");
}

#[test]
fn a_stretch_moved_with_set_keeps_the_list_in_time_order() {
    let mut m = model();
    add(&mut m, json!({"start_ms": 1_000, "end_ms": 3_000, "kind": "duo"}));
    add(&mut m, json!({"start_ms": 5_000, "end_ms": 7_000, "kind": "grid"}));

    let r = ok(call(&mut m, "editor.layouts.set", json!({"index": 0, "start_ms": 9_000, "end_ms": 11_000})));

    assert_eq!(spans(&mut m), [(5_000, 7_000), (9_000, 11_000)]);
    assert_eq!((r["index"].as_u64(), &r["kind"]), (Some(1), &json!("duo")), "its new place, its kind kept: {r}");
}

#[test]
fn a_stretch_moved_onto_another_is_refused_but_may_overlap_where_it_was() {
    let mut m = model();
    add(&mut m, json!({"start_ms": 1_000, "end_ms": 3_000, "kind": "duo"}));
    add(&mut m, json!({"start_ms": 5_000, "end_ms": 7_000, "kind": "grid"}));

    let onto = call(&mut m, "editor.layouts.set", json!({"index": 0, "end_ms": 6_000}));
    assert!(onto.as_ref().is_err_and(|e| e.starts_with("invalid:")), "{onto:?}");
    ok(call(&mut m, "editor.layouts.set", json!({"index": 0, "start_ms": 2_000, "end_ms": 4_000})));
    assert_eq!(spans(&mut m), [(2_000, 4_000), (5_000, 7_000)]);
}

#[test]
fn cameras_are_named_by_letter_or_number_and_listed_by_letter() {
    let mut m = model();

    let r = add(&mut m, json!({"start_ms": 0, "end_ms": 4_000, "kind": "duo", "cameras": ["c", 0]}));

    assert_eq!(r["cameras"], json!(["C", "A"]), "{r}");
    assert_eq!(m.seq().unwrap().layouts[0].cams, [2, 0], "kept as camera numbers");
}

#[test]
fn follow_false_stops_following_the_speaker() {
    let mut m = model();
    let r = add(&mut m, json!({"start_ms": 0, "end_ms": 4_000, "kind": "duo", "follow": true}));
    assert!(r["follow"].is_object(), "following: {r}");

    let r = ok(call(&mut m, "editor.layouts.set", json!({"index": 0, "follow": false})));

    assert_eq!(r["follow"], json!(null), "{r}");
    assert_eq!(m.seq().unwrap().layouts[0].follow, None);
}

#[test]
fn a_layout_of_your_own_with_a_speaker_slot_follows_the_speaker_unasked() {
    let speaker = CustomSlot {
        shows: SlotShows::Speaker,
        rect: (0.0, 0.0, 0.5, 1.0),
        shape: SlotShape::Rounded,
        border: None,
        shadow: 0,
        fit: false,
    };
    let cam = CustomSlot { shows: SlotShows::Camera(1), rect: (0.5, 0.0, 0.5, 1.0), ..speaker.clone() };
    let id = Id::new();
    let talk = CustomLayout { id, name: "Talk".into(), ratios: vec![("16:9".into(), vec![speaker, cam.clone()])] };
    let plain = CustomLayout { id: Id::new(), name: "Plain".into(), ratios: vec![("16:9".into(), vec![cam])] };
    let mut m = model_with(|p| p.canvases[0].sequence.custom_layouts = vec![talk, plain]);
    let mic = m.seq().unwrap().tracks[SOUND].id;

    let r = add(&mut m, json!({"start_ms": 0, "end_ms": 4_000, "yours": "talk"}));
    assert_eq!(r["yours"], json!(id), "found by name, whatever its case: {r}");
    assert_eq!(r["follow"]["mics"], json!([mic]), "its sound tracks heard: {r}");

    let r = add(&mut m, json!({"start_ms": 5_000, "end_ms": 8_000, "yours": "Plain"}));
    assert_eq!(r["follow"], json!(null), "no Speaker slot, nobody followed: {r}");
}

#[test]
fn a_stretch_set_is_one_undo_step_and_removing_it_another() {
    let mut m = model();
    add(&mut m, json!({"start_ms": 1_000, "end_ms": 3_000, "kind": "duo"}));
    let added = m.seq().unwrap().layouts.clone();

    ok(call(
        &mut m,
        "editor.layouts.set",
        json!({"index": 0, "start_ms": 4_000, "end_ms": 6_000, "kind": "grid", "cameras": ["B", "A"]}),
    ));
    ok(call(&mut m, "editor.layouts.remove", json!({"index": 0})));
    assert_eq!(spans(&mut m), []);

    m.step_back(true).expect("the removal");
    assert_eq!(spans(&mut m), [(4_000, 6_000)]);
    m.step_back(true).expect("the change");
    assert_eq!(m.seq().unwrap().layouts, added, "times, kind and cameras undone at once");
}
