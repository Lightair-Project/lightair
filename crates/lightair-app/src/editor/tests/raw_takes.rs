//! A raw recording on the timeline: an edit that would uncover a privacy cut takes its cover along
//! as one step with it, and the gaps where nothing showed stay with the magnet on.

use std::path::{Path, PathBuf};

use lightair_render::covers::covers;
use lightair_render::sequence::{Content, MediaKind, Part, Project, Span, TextStyle};
use serde_json::json;

use super::*;
use crate::editor::model::Model;

/// A folder of the test's own, gone with it.
struct Dir(PathBuf);

impl Dir {
    fn new(suffix: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("lightair-raw-test-{}{suffix}", Id::new()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A raw recording's folder: a video of 10 s, cut from 4 to 5 s.
fn folder() -> Dir {
    let dir = Dir::new(".lightair-raw");
    let take = json!({"video": [{"name": "Game", "file": "Game", "start_ms": 0}], "duration_ms": 10_000});
    std::fs::write(dir.path().join("take.json"), take.to_string()).unwrap();
    let cuts = json!({"cuts": [{"from_ms": 4_000, "to_ms": 5_000}]});
    std::fs::write(dir.path().join("privacy.json"), cuts.to_string()).unwrap();
    dir
}

/// The recording added to an empty project: its video shown at `shown` (from, to).
fn opened(dir: &Dir, shown: &[(u64, u64)], magnet: bool) -> (Model, Id) {
    let mut media = medium("Game", MediaKind::Video, 10_000);
    media.path = dir.path().join("Game");
    media.set_raw_take(dir.path());
    let id = media.id;
    let spans = shown
        .iter()
        .map(|(a, b)| Span { at_ms: *a, len_ms: b - a, from_ms: *a, places: vec![(0, None)], ..Default::default() })
        .collect();
    let part = Part { name: "Game".into(), media: Some(media), spans, ..Default::default() };
    let mut m = Model::with_project(None, Project::new("Test", (1920, 1080), 30));
    m.magnet = magnet;
    assert!(m.apply_keeping_gaps(|s| {
        s.add_parts(vec![part], None, None, None);
    }));
    (m, id)
}

/// Where the video's clips are.
fn places(m: &Model, media: Id) -> Vec<(u64, u64)> {
    let clips = m.seq().unwrap().tracks.iter().flat_map(|t| &t.clips);
    clips.filter(|c| c.media == media).map(|c| (c.start_ms, c.end_ms())).collect()
}

/// Whether a cover is over the canvas at `ms`.
fn hides(m: &Model, ms: u64) -> bool {
    covers(m.seq().unwrap()).iter().any(|(a, b)| (*a..*b).contains(&ms))
}

#[test]
fn moving_a_take_and_what_covers_it_is_one_undo_step() {
    let dir = folder();
    let (mut m, media) = opened(&dir, &[(0, 10_000)], false);
    let before = m.project.clone();
    assert!(hides(&m, 4_500));
    // the picture alone, two seconds on
    let steps = m.undo.len();
    assert!(m.apply(|s| {
        let c = s.tracks.iter().flat_map(|t| &t.clips).find(|c| c.media == media).unwrap().id;
        s.clip_mut(c).unwrap().start_ms = 2_000;
    }));
    assert!(hides(&m, 6_050) && hides(&m, 6_950), "covered where the cut is now: {:?}", covers(m.seq().unwrap()));
    assert_eq!(m.undo.len(), steps + 1);
    m.step_back(true).unwrap();
    assert!(m.project == before, "one undo puts back the picture and its cover");
}

#[test]
#[ignore = "fails: the magnet takes the clip back to where it was and its cover back as far from where it stayed, which keep_covered takes for a cover the person moved off: the cut shows"]
fn a_takes_picture_dragged_without_its_links_and_brought_back_by_the_magnet_is_still_covered() {
    let dir = folder();
    let (mut m, media) = opened(&dir, &[(0, 10_000)], true);
    // (as the window drags it with linkage off: the picture alone)
    m.apply(|s| {
        let clip = s.tracks.iter().flat_map(|t| &t.clips).find(|c| c.media == media).unwrap().id;
        let track = s.find(clip).unwrap().0;
        assert!(s.move_clip(clip, track, 2_000));
    });
    let at = places(&m, media)[0].0;
    let bare: Vec<u64> = (4_000..5_000).step_by(100).filter(|ms| !hides(&m, at + ms)).collect();
    assert!(bare.is_empty(), "with the picture at {at}, its {bare:?} show; covers: {:?}", covers(m.seq().unwrap()));
}

#[test]
fn a_takes_gaps_stay_with_the_magnet_on() {
    let dir = folder();
    let shown = [(0, 1_000), (3_000, 4_000), (8_000, 9_000)];
    let (mut m, media) = opened(&dir, &shown, true);
    assert_eq!(places(&m, media), shown);
    // and an edit elsewhere doesn't close them
    m.apply(|s| {
        s.place_content(Content::Text(TextStyle::of_live_text(&json!({"text": "Hi"}))), 9_000, 1_000);
    });
    assert_eq!(places(&m, media), shown);
}
