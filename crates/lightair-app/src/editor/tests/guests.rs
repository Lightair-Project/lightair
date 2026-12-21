//! A raw recording's remote guests in the layouts track: following the speaker hears each
//! guest's camera on their own voice's track, whatever other sound tracks the host has.

use lightair_render::guests::GuestOf;
use lightair_render::sequence::{MediaKind, Project, TakeRole, Track, TrackKind};
use lightair_store::raw_guests::GuestKind;
use serde_json::json;

use super::model::{call, ok};
use super::*;
use crate::editor::model::Model;

/// `m` as Maya's own file.
fn maya(mut m: Media, kind: GuestKind) -> Media {
    m.set_guest(Some(&GuestOf {
        key: "src-maya".into(),
        name: "Maya Chen".into(),
        colour: Some(0x2F8A63),
        kind,
        at_ms: Some(0),
        arriving: false,
        rec: "raw-1766325600000".into(),
        placed: None,
        voice: false,
        file: None,
        here_ms: None,
    }));
    m
}

#[test]
#[ignore = "fails: editor.layouts' follow takes every sound track in order, not each camera's own voice"]
fn following_the_speaker_hears_a_guests_camera_on_their_own_voice() {
    // the host's camera and microphone, a music track, and Maya's camera and voice as a raw
    // recording opens: her picture under the host's, her voice on a track of its own at the end
    let mut p = Project::new("Test", (1920, 1080), 30);
    let host = medium("Host camera", MediaKind::Video, 20_000);
    let mic = medium("Host microphone", MediaKind::Audio, 20_000);
    let music = medium("Music", MediaKind::Audio, 20_000);
    let cam = maya(medium("Maya Chen", MediaKind::Video, 20_000), GuestKind::Camera);
    let voice = maya(medium("Maya Chen", MediaKind::Audio, 20_000), GuestKind::Voice);
    let s = &mut p.canvases[0].sequence;
    s.tracks.insert(1, Track::empty(TrackKind::Video));
    s.tracks.push(Track::empty(TrackKind::Audio));
    s.tracks.push(Track::empty(TrackKind::Audio));
    for (track, m, camera) in
        [(0, &host, true), (1, &cam, true), (2, &mic, false), (3, &music, false), (4, &voice, false)]
    {
        let c = put(s, track, m.id, 0, 0, 20_000);
        if camera {
            s.clip_mut(c).unwrap().role = Some(TakeRole::Camera);
        }
    }
    let (mic_track, voice_track) = (s.tracks[2].id, s.tracks[4].id);
    p.media.extend([host, mic, music, cam, voice]);
    let mut m = Model::with_project(None, p);

    let r =
        ok(call(&mut m, "editor.layouts.add", json!({"start_ms": 0, "end_ms": 4_000, "kind": "duo", "follow": true})));

    // camera A heard on the host's microphone, camera B (Maya) on her own voice
    assert_eq!(r["follow"]["mics"], json!([mic_track, voice_track]), "{r}");
}
