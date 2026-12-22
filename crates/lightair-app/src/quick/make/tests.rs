//! With Raw off a quick recording's parts are deleted for good, so only when nothing is lost by it: its
//! video is whole, so were its parts, its card has gone and nobody asked to keep them. Its video needs a
//! VP9 encoder: skipped without.

use lightair_render::sequence::{Clip, TrackKind};
use serde_json::json;

use super::*;
use crate::take_stills::tests::{Dir, film};

/// The film's length.
const MS: u64 = 6_000;

/// A quick recording made into its video, Raw off, its card gone.
struct Made {
    dir: Dir,
    folder: PathBuf,
    video: PathBuf,
    item: Id,
    mark: Mark,
    /// Its parts' lengths as they read: the screen's, the microphone's.
    lasts: [Option<u64>; 2],
    left: bool,
}

impl Made {
    fn new(film: &[u8]) -> Made {
        let dir = Dir::new("");
        let (folder, video) = (dir.path().join("Quick 1.lightair-raw"), dir.path().join("Quick 1.mp4"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&video, film).unwrap();
        let take = json!({"quick": true, "duration_ms": MS, "video": [{"name": "Screen", "file": "screen.mp4"}],
                          "audio": ["mic.wav"]});
        std::fs::write(folder.join("take.json"), take.to_string()).unwrap();
        let mut item = Item::new(Kind::StudioTake, "Quick 1", vec![File::new(folder.join("screen.mp4"))], 0);
        item.duration_ms = Some(MS);
        let id = item.id;
        let workspace = dir.path().join("workspace");
        Index::add_to(&workspace, item).unwrap();
        let mark = Mark { workspace: Some(workspace), item: Some(id), video: Some(video.clone()), ..Mark::default() };
        Made { dir, folder, video, item: id, mark, lasts: [Some(MS); 2], left: true }
    }

    /// The recording as its parts were read.
    fn project(&self) -> Project {
        let mut p = Project::new("Quick 1", (320, 180), 10);
        for ((file, kind, on), ms) in
            [("screen.mp4", "video", TrackKind::Video), ("mic.wav", "audio", TrackKind::Audio)]
                .into_iter()
                .zip(self.lasts)
        {
            let Some(ms) = ms else { continue };
            let m: Media = serde_json::from_value(json!({
                "id": Id::new(), "name": file, "kind": kind, "path": self.folder.join(file), "duration_ms": ms,
                "width": 320, "height": 180,
            }))
            .unwrap();
            let track = p.canvases[0].sequence.tracks.iter_mut().find(|t| t.kind == on).unwrap();
            track.clips.push(Clip::new(m.id, 0, ms));
            p.media.push(m);
        }
        p
    }

    /// Lets the parts go, if they may: whether they're gone.
    fn lets_go(&self) -> bool {
        std::fs::write(self.folder.join("quick.json"), serde_json::to_vec(&self.mark).unwrap()).unwrap();
        let job = Job::new(&self.folder, MS, Stage::Made(self.video.clone()));
        assert!(job.project.set(Some(self.project())).is_ok());
        job.left.store(self.left, Ordering::Relaxed);
        job.let_parts_go();
        !self.folder.exists()
    }
}

/// The film's file; `None` without an encoder.
fn a_film() -> Option<Vec<u8>> {
    let dir = Dir::new("");
    let to = dir.path().join("film.mp4");
    film(&to, |_| 128).then(|| std::fs::read(to).unwrap())
}

#[test]
fn the_parts_stay_while_anything_would_be_lost_with_them() {
    let Some(film) = a_film() else { return };
    type Change = fn(&mut Made);
    let cases: [(&str, Change); 8] = [
        ("Raw is on", |m| m.mark.raw = true),
        ("Edit was pressed", |m| m.mark.keep = true),
        ("its card is still there", |m| m.left = false),
        ("a sound file couldn't be read", |m| m.lasts[1] = None),
        ("a sound file ends early", |m| m.lasts[1] = Some(MS / 2)),
        ("the video was moved away", |m| std::fs::rename(&m.video, m.dir.path().join("elsewhere.mp4")).unwrap()),
        ("the video is damaged", |m| std::fs::write(&m.video, b"not a video").unwrap()),
        ("the video is shorter than the recording", |m| m.lasts = [Some(MS * 2); 2]),
    ];
    for (why, change) in cases {
        let mut made = Made::new(&film);
        change(&mut made);
        assert!(!made.lets_go(), "deleted though {why}");
        let index = Index::load(made.mark.workspace.as_ref().unwrap());
        assert_eq!(index.get(made.item).unwrap().kind, Kind::StudioTake, "{why}: the Library still has its parts");
    }
}

#[test]
fn the_parts_go_once_the_video_is_all_there_is_to_keep_and_the_library_has_it() {
    let Some(film) = a_film() else { return };
    let made = Made::new(&film);
    assert!(made.lets_go());
    assert_eq!(std::fs::read(&made.video).unwrap(), film, "the video is as it was");
    let index = Index::load(made.mark.workspace.as_ref().unwrap());
    let item = index.get(made.item).unwrap();
    assert_eq!((item.kind, item.main_file()), (Kind::Recording, Some(made.video.as_path())));
    assert!(item.missing().is_empty(), "{:?}", item.files);
}
