//! The rest of the Editor over the Remote API (editor/api/more.rs), through `Model::answer`:
//! looks, compositing, a clip's sound and the canvas's ducking, words, zooms, the canvas's
//! settings and its in and out, and `editor.clip.set`'s extras. What an agent asks, what it
//! gets back, and what the project is after; every call one undo step, a refused call nothing.

use lightair_render::sequence::{MediaKind, Project, Track, TrackKind};
use lightair_render::speech::{Transcript, Word};
use serde_json::{Value, json};

use super::model::{call, ok};
use super::*;
use crate::editor::model::Model;

/// Three pictures cut together on track 0 (0–4, 4–8, 8–10 s of “Talk”), and a voice on track 1
/// from 2 s, 10 s long, whose words are written: "Hello um this is the show", a 2.7 s pause,
/// "uh welcome". Track 2 is an empty sound track.
struct Setup {
    m: Model,
    a: Id,
    b: Id,
    c: Id,
    voice: Id,
}

fn words() -> Transcript {
    let w = |a, b, t: &str| Word { start_ms: a, end_ms: b, text: t.to_string() };
    Transcript {
        language: "en".into(),
        words: vec![
            w(1_000, 1_400, "Hello"),
            w(1_500, 1_800, " um"),
            w(1_900, 2_200, " this"),
            w(2_300, 2_500, " is"),
            w(2_600, 2_800, " the"),
            w(2_900, 3_300, " show"),
            w(6_000, 6_300, " uh"),
            w(6_400, 7_000, " welcome"),
        ],
    }
}

fn setup() -> Setup {
    setup_with(|_| {})
}

fn setup_with(more: impl FnOnce(&mut Project)) -> Setup {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let talk = medium("Talk", MediaKind::Video, 60_000);
    let mut voice_m = medium("Voice", MediaKind::Audio, 20_000);
    voice_m.transcript = Some(words());
    let s = &mut p.canvases[0].sequence;
    let a = put(s, PICTURE, talk.id, 0, 0, 4_000);
    let b = put(s, PICTURE, talk.id, 4_000, 4_000, 8_000);
    let c = put(s, PICTURE, talk.id, 8_000, 8_000, 10_000);
    let voice = put(s, SOUND, voice_m.id, 2_000, 0, 10_000);
    s.tracks.push(Track::empty(TrackKind::Audio));
    p.media.extend([talk, voice_m]);
    more(&mut p);
    Setup { m: Model::with_project(None, p), a, b, c, voice }
}

fn ask(m: &mut Model, method: &str, p: Value) -> Value {
    ok(call(m, method, p))
}

fn refused(r: &Result<Value, String>, kind: &str, says: &[&str]) -> bool {
    r.as_ref().is_err_and(|e| e.starts_with(kind) && says.iter().all(|s| e.contains(s)))
}

fn id(c: Id) -> String {
    c.to_string()
}

// ------------------------------------------------------------ looks

/// Whatever the catalog lists can be applied: every picture effect to a picture, every sound
/// effect to a sound, every transition at a cut, every blend mode.
#[test]
fn everything_the_catalog_lists_can_be_applied() {
    let Setup { mut m, b, voice, .. } = setup();
    let cat = ask(&mut m, "editor.looks.catalog", json!({}));
    let list = |k: &str| -> Vec<String> {
        cat[k]
            .as_array()
            .unwrap_or_else(|| panic!("the catalog lists {k}"))
            .iter()
            .map(|e| e.get("kind").unwrap_or(e).as_str().unwrap().to_string())
            .collect()
    };
    assert!(!list("effects").is_empty() && !list("sound_effects").is_empty());

    for kind in list("effects") {
        ok(call(&mut m, "editor.looks.effect.add", json!({"clip": id(b), "kind": kind})));
    }
    for kind in list("sound_effects") {
        ok(call(&mut m, "editor.sound.effect.add", json!({"clip": id(voice), "kind": kind})));
    }
    for kind in list("transitions") {
        ok(call(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": kind})));
    }
    for blend in list("blend_modes") {
        ok(call(&mut m, "editor.compose.set", json!({"clip": id(b), "blend": blend})));
    }
    for name in list("filters") {
        ok(call(&mut m, "editor.looks.filter", json!({"clip": id(b), "preset": name})));
    }
}

#[test]
fn a_filter_is_its_preset_with_the_settings_given_over_it() {
    let Setup { mut m, a, b, .. } = setup();

    let r = ask(&mut m, "editor.looks.filter", json!({"clips": [id(a), id(b)], "preset": "warm", "saturation": 1.5}));

    let warm = lightair_render::sequence::Filter::PRESETS.iter().find(|f| f.0 == "Warm").unwrap().1;
    let want = lightair_render::sequence::Filter { saturation: 1.5, ..warm };
    assert_eq!(r["filter"], serde_json::to_value(want).unwrap(), "{r}");
    for c in [a, b] {
        assert_eq!(clip(m.seq().unwrap(), c).filter, want, "both clips");
    }
}

#[test]
fn a_filter_setting_out_of_range_is_refused_with_its_range_and_changes_nothing() {
    let Setup { mut m, a, .. } = setup();
    let before = m.seq().unwrap().clone();

    let r = call(&mut m, "editor.looks.filter", json!({"clip": id(a), "preset": "Warm", "brightness": 3.0}));

    assert!(refused(&r, "invalid:", &["brightness", "-1", "1"]), "{r:?}");
    assert_eq!(m.seq().unwrap(), &before);
}

/// An effect with a number setting, from the catalog: its kind, the setting, its range.
fn effect_with_a_number(m: &mut Model) -> (String, String, f64, f64) {
    let cat = ask(m, "editor.looks.catalog", json!({}));
    cat["effects"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|e| {
            let s = e["settings"].as_array()?.iter().find(|s| s["kind"] == json!("number"))?;
            Some((
                e["kind"].as_str()?.to_string(),
                s["key"].as_str()?.to_string(),
                s["min"].as_f64()?,
                s["max"].as_f64()?,
            ))
        })
        .expect("an effect with a number setting")
}

#[test]
fn an_effects_settings_are_checked_against_the_catalog() {
    let Setup { mut m, a, .. } = setup();
    let (kind, key, lo, hi) = effect_with_a_number(&mut m);
    let mid = (lo + hi) / 2.0;

    let added =
        ask(&mut m, "editor.looks.effect.add", json!({"clip": id(a), "kind": kind, "settings": {key.clone(): mid}}));
    let too_big = call(
        &mut m,
        "editor.looks.effect.set",
        json!({"clip": id(a), "effect": kind, "settings": {key.clone(): hi + 1.0}}),
    );
    let no_such =
        call(&mut m, "editor.looks.effect.set", json!({"clip": id(a), "effect": kind, "settings": {"wobble": 1}}));

    assert!((added["settings"][&key].as_f64().unwrap() - mid).abs() < 1e-3, "{added}");
    assert!(refused(&too_big, "invalid:", &[&key, &lo.to_string(), &hi.to_string()]), "the range is said: {too_big:?}");
    assert!(refused(&no_such, "invalid:", &["wobble", &key]), "the settings it has are said: {no_such:?}");
    let now = &clip(m.seq().unwrap(), a).effects[0];
    assert!((now.settings[&key].as_f64().unwrap() - mid).abs() < 1e-3, "unchanged by the refusals");
}

#[test]
fn an_effect_is_set_by_its_kind_and_removed_with_its_keys() {
    let Setup { mut m, a, .. } = setup();
    let (kind, key, lo, _) = effect_with_a_number(&mut m);
    let e = ask(&mut m, "editor.looks.effect.add", json!({"clip": id(a), "kind": kind}));
    let prop = format!("fx.{}.{key}", e["id"].as_str().unwrap());
    ok(call(&mut m, "editor.clip.key", json!({"clip": id(a), "property": prop, "at_ms": 1_000, "value": lo})));

    let set = ask(&mut m, "editor.looks.effect.set", json!({"clip": id(a), "effect": kind, "on": false}));
    assert_eq!(set["on"], json!(false), "{set}");

    let left = ask(&mut m, "editor.looks.effect.remove", json!({"clip": id(a), "effect": e["id"]}));
    assert_eq!(left["effects"], json!([]), "{left}");
    assert!(clip(m.seq().unwrap(), a).keys_of(&prop).is_empty(), "its keys went with it");
}

#[test]
fn a_transition_goes_at_one_cut_or_every_cut_never_longer_than_a_side() {
    let Setup { mut m, a, b, c, .. } = setup();

    let one =
        ask(&mut m, "editor.looks.transition", json!({"clip": id(c), "kind": "Crossfade", "duration_ms": 10_000}));
    assert_eq!(one["cuts"], json!(1));
    let t = clip(m.seq().unwrap(), c).transition.expect("a transition at the cut before C");
    assert_eq!(t.duration_ms, 2_000, "no longer than C itself");

    let first = call(&mut m, "editor.looks.transition", json!({"clip": id(a), "kind": "Crossfade"}));
    assert!(refused(&first, "state:", &["cut"]), "nothing before A: {first:?}");

    let every = ask(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": "Wipe", "every": true}));
    assert_eq!(every["cuts"], json!(2), "{every}");
    ask(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": "none", "every": true}));
    let s = m.seq().unwrap();
    assert!([b, c].iter().all(|x| clip(s, *x).transition.is_none()), "all taken off");
}

#[test]
fn an_animation_goes_in_its_slot_and_none_takes_it_off() {
    let Setup { mut m, a, .. } = setup();

    let r =
        ask(&mut m, "editor.looks.animation", json!({"clip": id(a), "slot": "in", "kind": "fade", "duration_ms": 800}));
    assert_eq!(r["motion"]["in"]["ms"], json!(800), "{r}");
    assert!(clip(m.seq().unwrap(), a).motion.enter.is_some());

    let bad = call(&mut m, "editor.looks.animation", json!({"clip": id(a), "slot": "middle", "kind": "fade"}));
    assert!(refused(&bad, "invalid:", &["middle", "in, out, combo"]), "{bad:?}");

    ask(&mut m, "editor.looks.animation", json!({"clip": id(a), "slot": "in", "kind": "none"}));
    assert!(clip(m.seq().unwrap(), a).motion.enter.is_none());
}

#[test]
fn looks_are_for_pictures_not_sound() {
    let Setup { mut m, voice, .. } = setup();

    let r = call(&mut m, "editor.looks.filter", json!({"clip": id(voice), "preset": "Warm"}));

    assert!(refused(&r, "invalid:", &["sound"]), "{r:?}");
}

// ------------------------------------------------------------ names

/// Names are matched whatever the case and the dashes, or by a start only one name has; a
/// start more than one has is refused, naming them.
#[test]
fn names_match_by_case_and_unique_start_and_an_ambiguous_start_is_refused() {
    let Setup { mut m, b, .. } = setup();

    ok(call(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": "DIP-TO-BLACK"})));
    // (a start only one name has: "cross" alone is Crossfade's and Cross zoom's)
    ok(call(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": "crossf"})));
    let crossfade = clip(m.seq().unwrap(), b).transition.unwrap().kind;
    ok(call(&mut m, "editor.canvas.set", json!({"safe_area": "social"})));
    let dip = call(&mut m, "editor.looks.transition", json!({"clip": id(b), "kind": "dip"}));

    assert_eq!(crossfade, lightair_render::sequence::TransitionKind::Crossfade);
    assert_eq!(m.seq().unwrap().safe_area, Some(lightair_render::sequence::SafeArea::Social));
    assert!(refused(&dip, "invalid:", &["Dip to black", "Dip to white"]), "{dip:?}");
    assert_eq!(clip(m.seq().unwrap(), b).transition.unwrap().kind, crossfade, "the refusal changed nothing");
}

// ------------------------------------------------------------ compose

#[test]
fn a_luma_key_refuses_a_chroma_keys_setting_and_the_other_way_round() {
    let Setup { mut m, a, .. } = setup();

    let luma = ask(&mut m, "editor.compose.set", json!({"clip": id(a), "key": "luma", "low": 0.2}));
    let wrong = call(&mut m, "editor.compose.set", json!({"clip": id(a), "similarity": 0.4}));
    let chroma =
        ask(&mut m, "editor.compose.set", json!({"clip": id(a), "key": "chroma", "color": "#00FF00", "spill": 0.3}));
    let wrong2 = call(&mut m, "editor.compose.set", json!({"clip": id(a), "softness": 0.1}));

    assert_eq!((&luma["key"]["key"], &luma["key"]["low"]), (&json!("luma"), &json!(0.2_f32)), "{luma}");
    assert!(refused(&wrong, "invalid:", &["similarity", "luma"]), "{wrong:?}");
    assert_eq!((&chroma["key"]["key"], &chroma["key"]["color"]), (&json!("chroma"), &json!("#00FF00")), "{chroma}");
    assert!(refused(&wrong2, "invalid:", &["softness", "chroma"]), "{wrong2:?}");
}

#[test]
fn masks_are_added_set_by_number_and_removed_with_their_keys() {
    let Setup { mut m, a, .. } = setup();

    ask(
        &mut m,
        "editor.compose.mask.add",
        json!({"clip": id(a), "shape": "ellipse", "x": 0.5, "y": 0.5, "w": 0.4, "h": 0.4}),
    );
    let two = ask(
        &mut m,
        "editor.compose.mask.add",
        json!({"clip": id(a), "shape": "rectangle", "radius": 0.2, "mode": "subtract"}),
    );
    assert_eq!(two["masks"].as_array().map(Vec::len), Some(2), "{two}");
    assert_eq!(
        (&two["masks"][1]["shape"], &two["masks"][1]["mode"]),
        (&json!("rectangle"), &json!("subtract")),
        "{two}"
    );

    let set =
        ask(&mut m, "editor.compose.mask.set", json!({"clip": id(a), "mask": 1, "feather": 0.25, "invert": true}));
    assert_eq!((&set["masks"][0]["feather"], &set["masks"][0]["invert"]), (&json!(0.25), &json!(true)), "{set}");
    let mask1 = set["masks"][0]["id"].as_str().unwrap().to_string();
    let prop = format!("mask.{mask1}.x");
    ok(call(&mut m, "editor.clip.key", json!({"clip": id(a), "property": prop, "at_ms": 1_000, "value": 0.3})));

    let path =
        call(&mut m, "editor.compose.mask.add", json!({"clip": id(a), "shape": "path", "points": [[0, 0], [1, 1]]}));
    assert!(refused(&path, "invalid:", &["three"]), "{path:?}");

    let left = ask(&mut m, "editor.compose.mask.remove", json!({"clip": id(a), "mask": mask1}));
    assert_eq!(left["masks"].as_array().map(Vec::len), Some(1), "{left}");
    assert_eq!(left["masks"][0]["mask"], json!(1), "renumbered");
    assert!(clip(m.seq().unwrap(), a).keys_of(&prop).is_empty(), "its keys went with it");
}

// ------------------------------------------------------------ sound

#[test]
fn a_sounds_effects_and_voice_clean_up_are_set_and_listed() {
    let Setup { mut m, voice, a, .. } = setup();

    ask(&mut m, "editor.sound.effect.add", json!({"clip": id(voice), "kind": "audio.gain", "settings": {"db": -6.0}}));
    ask(&mut m, "editor.sound.voice", json!({"clip": id(voice), "amount": 0.7, "podcast": true}));
    let list = ask(&mut m, "editor.sound.list", json!({"clip": id(voice)}));

    assert_eq!(list["effects"][0]["kind"], json!("audio.gain"), "{list}");
    assert_eq!(list["effects"][0]["settings"]["db"], json!(-6.0), "{list}");
    assert!(
        (list["voice"]["amount"].as_f64().unwrap() - 0.7).abs() < 1e-6 && list["voice"]["podcast"] == json!(true),
        "{list}"
    );

    ask(&mut m, "editor.sound.voice", json!({"clip": id(voice), "amount": "off"}));
    assert_eq!(ask(&mut m, "editor.sound.list", json!({"clip": id(voice)}))["voice"], json!(null));
    let picture = call(&mut m, "editor.sound.effect.add", json!({"clip": id(a), "kind": "audio.gain"}));
    assert!(refused(&picture, "invalid:", &["no sound"]), "a picture with no sound of its own: {picture:?}");
}

#[test]
fn ducking_is_set_within_its_ranges_and_reset_keeping_on() {
    let Setup { mut m, .. } = setup();

    let r = ask(&mut m, "editor.sound.ducking", json!({"on": false, "amount_db": 20, "threshold_db": -30}));
    assert_eq!(r["ducking"]["amount_db"], json!(20.0), "{r}");
    let bad = call(&mut m, "editor.sound.ducking", json!({"amount_db": 50, "release_ms": 100}));
    assert!(refused(&bad, "invalid:", &["amount_db", "40"]), "{bad:?}");
    assert_eq!(
        m.seq().unwrap().ducking.release_ms,
        lightair_render::sequence::Ducking::default().release_ms,
        "nothing changed"
    );

    let reset = ask(&mut m, "editor.sound.ducking", json!({"reset": true}));
    let d = lightair_render::sequence::Ducking::default();
    assert_eq!(reset["ducking"]["on"], json!(false), "on kept: {reset}");
    assert_eq!(reset["ducking"]["amount_db"], json!(d.amount_db), "{reset}");
}

/// Music turned down under the voice (heard from its written words), written as the music's
/// own volume keys: down where the voice speaks, and no longer ducked.
#[test]
fn ducking_is_written_as_volume_keys() {
    let mut music = Id::nil();
    let Setup { mut m, .. } = setup_with(|p| {
        let tune = medium("Music", MediaKind::Audio, 60_000);
        music = put(&mut p.canvases[0].sequence, 2, tune.id, 0, 0, 14_000);
        p.media.push(tune);
    });
    let not_ducked = call(&mut m, "editor.sound.duck_as_keys", json!({"clip": id(music)}));
    assert!(refused(&not_ducked, "state:", &["duck: true"]), "{not_ducked:?}");
    ok(call(&mut m, "editor.clip.set", json!({"clip": id(music), "duck": true})));

    let r = ask(&mut m, "editor.sound.duck_as_keys", json!({"clip": id(music)}));

    assert!(r["volume_keys"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(ask(&mut m, "editor.sound.list", json!({"clip": id(music)}))["duck"], json!(false));
    let c = clip(m.seq().unwrap(), music);
    // "this is the show" is heard from 3.9 s on the timeline; long before it, the music is up
    assert!(
        c.volume_at(5_000) < c.volume_at(500) * 0.5,
        "{} at 5 s, {} at 0.5 s",
        c.volume_at(5_000),
        c.volume_at(500)
    );
}

// ------------------------------------------------------------ words

#[test]
fn a_clips_words_are_read_with_their_place_on_the_timeline_and_fillers_marked() {
    let Setup { mut m, voice, .. } = setup();

    let r = ask(&mut m, "editor.words.get", json!({"clip": id(voice)}));

    let words = r["words"].as_array().unwrap();
    assert_eq!(words.len(), 8, "{r}");
    assert_eq!(
        (&words[0]["text"], &words[0]["start_ms"], &words[0]["at_ms"]),
        (&json!("Hello"), &json!(1_000), &json!(3_000)),
        "{r}"
    );
    let fillers: Vec<&str> =
        words.iter().filter(|w| w["filler"] == json!(true)).map(|w| w["text"].as_str().unwrap()).collect();
    assert_eq!(fillers, ["um", "uh"], "{r}");
}

/// The voice's clip ends (on the timeline) after cutting out `ms`.
fn voice_end(m: &Model) -> u64 {
    let s = m.seq().unwrap();
    s.tracks[SOUND].clips.iter().map(|c| c.end_ms()).max().unwrap()
}

#[test]
fn cutting_words_by_number_closes_up_and_the_first_piece_keeps_the_clips_id() {
    let Setup { mut m, voice, .. } = setup();
    let end = voice_end(&m);

    let r = ask(&mut m, "editor.words.cut", json!({"clip": id(voice), "words": [1]}));

    assert_eq!(r["removed_ms"], json!(300), "“um”: {r}");
    let s = m.seq().unwrap();
    let first = clip(s, voice);
    assert_eq!((first.start_ms, first.end_ms()), (2_000, 3_500), "the clip up to “um”: {}", span(first));
    let rest = s.tracks[SOUND].clips.iter().find(|c| c.id != voice).expect("the rest");
    assert_eq!((rest.start_ms, rest.in_ms), (3_500, 1_800), "the rest closes up from after “um”: {}", span(rest));
    assert_eq!(voice_end(&m), end - 300);
}

#[test]
fn cutting_a_range_of_the_file_takes_it_out() {
    let Setup { mut m, voice, .. } = setup();
    let end = voice_end(&m);

    let r = ask(&mut m, "editor.words.cut", json!({"clip": id(voice), "ranges": [[3_300, 6_000]]}));
    let bad = call(&mut m, "editor.words.cut", json!({"clip": id(voice), "ranges": [[5_000, 4_000]]}));

    assert_eq!(r["removed_ms"], json!(2_700), "{r}");
    assert_eq!(voice_end(&m), end - 2_700);
    assert!(refused(&bad, "invalid:", &["ranges"]), "{bad:?}");
}

#[test]
fn tightening_takes_out_fillers_and_long_pauses_by_the_thresholds_given() {
    // (each on a fresh project: "um" and "uh" are 300 ms each, the pause is 2.7 s)
    let removed = |p: Value| {
        let Setup { mut m, voice, .. } = setup();
        let mut p = p;
        p["clip"] = json!(id(voice));
        ask(&mut m, "editor.words.tighten", p)["removed_ms"].as_u64().unwrap()
    };

    assert_eq!(removed(json!({})), 600 + 2_400, "fillers, and the pause down to 300 ms");
    assert_eq!(removed(json!({"pauses": false})), 600, "only fillers");
    assert_eq!(removed(json!({"fillers": false})), 2_400, "only the pause");
    assert_eq!(removed(json!({"pause_ms": 3_000})), 600, "a 2.7 s pause isn't long by 3 s");
    assert_eq!(removed(json!({"pause_ms": 1_000, "keep_ms": 1_000})), 600 + 1_700, "a second of it kept");
}

/// “Talk” (its words written) on the picture track, 0–10 s, and its own sound under it, linked.
fn talk_with_sound() -> (Model, Id) {
    let mut p = Project::new("Test", (1920, 1080), 30);
    let mut talk = medium("Talk", MediaKind::Video, 20_000);
    talk.transcript = Some(words());
    let s = &mut p.canvases[0].sequence;
    let picture = put(s, PICTURE, talk.id, 0, 0, 10_000);
    let sound = put(s, SOUND, talk.id, 0, 0, 10_000);
    link(s, &[picture, sound]);
    p.media.push(talk);
    (Model::with_project(None, p), picture)
}

/// Where each track's clips end.
fn ends(m: &Model) -> (u64, u64) {
    let s = m.seq().unwrap();
    let end = |t: usize| s.tracks[t].clips.iter().map(|c| c.end_ms()).max().unwrap();
    (end(PICTURE), end(SOUND))
}

/// A picture and its own sound, linked: cutting words from one takes them from both, or
/// the sound runs on out of step with the picture; one undo puts both back.
#[test]
fn cutting_words_from_a_picture_cuts_its_linked_sound_too() {
    let (mut m, picture) = talk_with_sound();

    ask(&mut m, "editor.words.cut", json!({"clip": id(picture), "words": [1]}));

    assert_eq!(ends(&m), (9_700, 9_700), "(picture, sound)");
    m.step_back(true).expect("a step");
    assert_eq!(ends(&m), (10_000, 10_000), "both back in one undo");
}

#[test]
fn cutting_words_alone_cuts_only_the_clip_named() {
    let (mut m, picture) = talk_with_sound();

    ask(&mut m, "editor.words.cut", json!({"clip": id(picture), "words": [1], "alone": true}));

    assert_eq!(ends(&m), (9_700, 10_000), "(picture, sound)");
}

// ------------------------------------------------------------ zooms

#[test]
fn zooms_are_added_over_pictures_set_and_removed() {
    let Setup { mut m, .. } = setup();

    let z =
        ask(&mut m, "editor.zooms.add", json!({"start_ms": 1_000, "end_ms": 3_000, "scale": 2.0, "x": 0.3, "y": 0.4}));
    assert_eq!((&z["zoom"], &z["focus"]["x"]), (&json!(1), &json!(0.3_f32)), "{z}");
    let over = call(&mut m, "editor.zooms.add", json!({"start_ms": 2_000, "end_ms": 4_000}));
    assert!(refused(&over, "state:", &["another zoom"]), "{over:?}");

    let set = ask(&mut m, "editor.zooms.set", json!({"zoom": 1, "scale": 3.0, "follow": true}));
    assert_eq!((&set["scale"], &set["focus"], &set["auto"]), (&json!(3.0), &json!("pointer"), &json!(false)), "{set}");
    let list = ask(&mut m, "editor.zooms.list", json!({}));
    assert_eq!(list["zooms"].as_array().map(Vec::len), Some(1), "{list}");

    let left = ask(&mut m, "editor.zooms.remove", json!({"zoom": 1}));
    assert_eq!(left["zooms"], json!(0));
    let gone = call(&mut m, "editor.zooms.remove", json!({"zoom": 1}));
    assert!(refused(&gone, "not found:", &["zoom 1"]), "{gone:?}");
}

#[test]
fn a_zoom_where_there_is_no_picture_is_refused() {
    let Setup { mut m, .. } = setup();

    let r = call(&mut m, "editor.zooms.add", json!({"start_ms": 10_500, "end_ms": 11_500}));

    assert!(refused(&r, "state:", &["over"]), "only the voice is there: {r:?}");
}

#[test]
fn the_zoom_track_is_shown_or_hidden() {
    let Setup { mut m, .. } = setup();

    ask(&mut m, "editor.zooms.show", json!({"on": false}));

    assert_eq!(ask(&mut m, "editor.zooms.list", json!({}))["shown"], json!(false));
    assert!(m.seq().unwrap().zooms_hidden);
}

// ------------------------------------------------------------ canvas and range

#[test]
fn a_canvas_is_set_in_one_step() {
    let Setup { mut m, .. } = setup();

    let r = ask(
        &mut m,
        "editor.canvas.set",
        json!({"size": "vertical", "fps": 25, "background": "#112233", "name": "Reel", "export_preset": lightair_render::exporter::PRESETS[0].0}),
    );

    assert_eq!((&r["name"], &r["size"], &r["fps"]), (&json!("Reel"), &json!([1080, 1920]), &json!(25.0)), "{r}");
    let s = m.seq().unwrap();
    assert_eq!(s.background, Some(lightair_render::sequence::Background::Color { color: 0x112233 }));
    assert_eq!(s.export, Some(lightair_render::exporter::PRESETS[0].2));
    m.step_back(true).expect("one step");
    let back = ask(&mut m, "editor.canvases.list", json!({}));
    assert_eq!(
        (&back["canvases"][0]["name"], &back["canvases"][0]["size"]),
        (&json!("Landscape"), &json!([1920, 1080])),
        "{back}"
    );
}

#[test]
fn a_canvas_setting_refused_leaves_the_others_unset() {
    let Setup { mut m, .. } = setup();

    let r = call(&mut m, "editor.canvas.set", json!({"size": "vertical", "fps": 500}));

    assert!(refused(&r, "invalid:", &["fps", "240"]), "{r:?}");
    assert_eq!(m.seq().unwrap().size, (1920, 1080));
    assert_eq!(m.step_back(true), None);
}

#[test]
fn the_in_and_out_marks_set_what_the_export_takes() {
    let Setup { mut m, .. } = setup();

    ask(&mut m, "editor.range.set", json!({"in_ms": 1_000, "out_ms": 5_000}));
    assert_eq!(m.seq().unwrap().export_range(), (1_000, 5_000));
    let r = ask(&mut m, "editor.range.set", json!({"out_ms": 7_000}));
    assert_eq!((&r["in_ms"], &r["out_ms"]), (&json!(1_000), &json!(7_000)), "the in mark kept: {r}");
    let backwards = call(&mut m, "editor.range.set", json!({"out_ms": 500}));
    assert!(refused(&backwards, "invalid:", &["after"]), "{backwards:?}");
    assert_eq!(m.seq().unwrap().export_range(), (1_000, 7_000));

    ask(&mut m, "editor.range.clear", json!({}));
    let whole = m.seq().unwrap().duration_ms();
    assert_eq!(m.seq().unwrap().export_range(), (0, whole));
}

// ------------------------------------------------------------ clip.set extras, one step

#[test]
fn a_clips_crop_flip_corners_and_border_are_set() {
    let Setup { mut m, a, .. } = setup();

    ask(
        &mut m,
        "editor.clip.set",
        json!({"clip": id(a), "crop": [0.1, 0.0, 0.1, 0.2], "flip_h": true, "radius": 0.1, "border": {"color": "#FF0000", "width": 6}}),
    );

    let c = clip(m.seq().unwrap(), a);
    assert_eq!((c.crop, c.flip_h, c.flip_v, c.radius), ((0.1, 0.0, 0.1, 0.2), true, false, 0.1));
    assert_eq!(c.border, Some((0xFF0000, 6.0)));
    ask(&mut m, "editor.clip.set", json!({"clip": id(a), "border": null}));
    assert_eq!(clip(m.seq().unwrap(), a).border, None);
}

#[test]
fn one_call_is_one_undo_step() {
    let Setup { mut m, a, .. } = setup();
    let before = clip(m.seq().unwrap(), a).clone();

    ask(&mut m, "editor.clip.set", json!({"clip": id(a), "volume": 0.5, "crop": [0.1, 0.1, 0.1, 0.1], "flip_v": true}));
    let changed = clip(m.seq().unwrap(), a).clone();
    assert!(changed.volume == 0.5 && changed.flip_v && changed.crop.0 > 0.0, "{}", span(&changed));

    m.step_back(true).expect("a step");
    assert_eq!(clip(m.seq().unwrap(), a), &before, "volume, crop and flip all undone at once");
    assert_eq!(m.step_back(true), None, "and that was the only step");
}

#[test]
fn a_refused_call_changes_nothing() {
    let Setup { mut m, a, voice, .. } = setup();
    let before = m.seq().unwrap().clone();

    let crop = call(&mut m, "editor.clip.set", json!({"clip": id(a), "volume": 0.5, "crop": [0.5, 0, 0.5, 0]}));
    let sound = call(&mut m, "editor.clip.set", json!({"clip": id(voice), "volume": 0.5, "flip_h": true}));
    let border = call(&mut m, "editor.clip.set", json!({"clip": id(a), "volume": 0.5, "border": {"color": "red"}}));

    assert!(refused(&crop, "invalid:", &["crop"]), "{crop:?}");
    assert!(refused(&sound, "invalid:", &["sound"]), "a sound has no picture to flip: {sound:?}");
    assert!(refused(&border, "invalid:", &["border"]), "{border:?}");
    assert_eq!(m.seq().unwrap(), &before, "the volume wasn't set either");
    assert_eq!(m.step_back(true), None, "no undo step");
}
