//! The card of a raw recording that hides something never shows what it hides: not the program's
//! picture from while it recorded, nor a still from before the take changed; one made of the take
//! has its privacy cuts and its faces hidden. Drawing one needs a GPU, and the take's video a VP9
//! encoder: skipped without.

use std::sync::{Arc, Once};

use lightair_store::recordings::File;
use serde_json::{Value, json};

use super::*;

/// The brightness of the test videos' faces, that no finder knows: it stops on them.
const UNFINDABLE: u8 = 230;

/// Finds no face in any picture, and stops on a white one. (The system's own isn't used.)
fn find(bgra: &mut [u8], w: usize, h: usize, stride: usize) -> Option<Vec<face_blur::Face>> {
    let middle = bgra[h / 2 * stride + w / 2 * 4];
    (middle < UNFINDABLE - 20).then(Vec::new)
}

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

struct Take {
    ws: Dir,
    folder: PathBuf,
    item: Item,
}

impl Take {
    /// A workspace with a raw recording of `video` (its `take.json` entry's extra fields), and the
    /// program's picture on its card.
    fn new(video: Value) -> Take {
        static FINDER: Once = Once::new();
        FINDER.call_once(|| face_blur::set_finder(find));
        let ws = Dir::new("");
        let folder = ws.path().join("recordings").join("Raw 1.lightair-raw");
        std::fs::create_dir_all(&folder).unwrap();
        let mut entry = json!({"name": "Game", "file": "Game.mp4", "kind": "video", "start_ms": 0});
        entry.as_object_mut().unwrap().extend(video.as_object().unwrap().clone());
        std::fs::write(folder.join("take.json"), json!({"video": [entry], "duration_ms": 6_000}).to_string()).unwrap();
        let mut item = Item::new(Kind::StudioTake, "Raw 1", vec![File::new(folder.join("Game.mp4"))], 0);
        let dir = recordings::thumbnails_dir(ws.path());
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join(format!("{}.png", item.id));
        std::fs::write(&program, b"the program's picture").unwrap();
        item.thumbnail = Some(program);
        Take { ws, folder, item }
    }

    fn cut(&self, cuts: &str) {
        std::fs::write(self.folder.join("privacy.json"), cuts).unwrap();
    }

    /// Its video: 6 s at 10 a second, each picture one grey, as `grey` gives it at a time in ms.
    /// False without an encoder.
    fn film(&self, grey: impl Fn(i64) -> u8) -> bool {
        use lightair_encode::encoder::{EncodedVideo, VideoOutput, VideoSettings};
        use lightair_encode::software::vp9;
        use lightair_encode::{Container, Recorder, RecorderOptions, TrackFormat, TrackSpec, VideoCodec};
        let (w, h) = (320u32, 180u32);
        let got: Arc<Mutex<Vec<EncodedVideo>>> = Arc::default();
        let sink = got.clone();
        let settings = VideoSettings::streaming(VideoCodec::Vp9, w, h, 10, 1_000);
        let options =
            vp9::Options { cpu_used: 8, threads: 0, tile_columns: 0, lag_in_frames: 0, pass: Default::default() };
        let packet = Box::new(move |o| {
            if let VideoOutput::Packet(p) = o {
                sink.lock().unwrap().push(p);
            }
        });
        if lightair_render::shared_gpu().is_err() {
            eprintln!("no GPU here; skipping");
            return false;
        }
        let Ok(enc) = vp9::Encoder::new(settings, options, packet, None) else {
            eprintln!("no VP9 encoder in this build; skipping");
            return false;
        };
        let grey_plane = vec![128u8; (w * h / 4) as usize];
        for i in 0..60i64 {
            // (limited range)
            let y = vec![(16.0 + grey(i * 100) as f32 * 219.0 / 255.0).round() as u8; (w * h) as usize];
            let (u, v) = (&grey_plane, &grey_plane);
            let f = vp9::Frame::I420 { y: &y, u, v, y_stride: w as usize, uv_stride: (w / 2) as usize };
            enc.encode(f, i * 100_000_000, false).unwrap();
        }
        enc.finish().unwrap();
        let packets = got.lock().unwrap().clone();
        let format = packets[0].format.clone().unwrap();
        let spec = TrackSpec::new(TrackFormat::Video((*format).clone()));
        let options = RecorderOptions::default();
        let mut rec = Recorder::create(self.folder.join("Game.mp4"), Container::Mp4, vec![spec], options).unwrap();
        for p in &packets {
            rec.write(0, p.packet()).unwrap();
        }
        rec.finish().unwrap();
        true
    }

    /// Its stills made now, in order: their file names' ends and the grey in their middle.
    fn stills(&self) -> (Option<bool>, Vec<(PathBuf, u8)>) {
        let mut all = Vec::new();
        let done = make(self.ws.path(), &self.item, |file| {
            let img = image::open(&file).unwrap().to_rgb8();
            let grey = img.get_pixel(img.width() / 2, img.height() / 2)[0];
            all.push((file, grey));
        });
        (done, all)
    }
}

const A_CUT: &str = r#"{"cuts": [{"from_ms": 2000, "to_ms": 4000}]}"#;

fn blurred() -> Value {
    json!({"face_blur": [{"at_ms": 0, "on": true, "settings": {}}]})
}

#[test]
fn a_take_that_hides_something_never_has_the_programs_picture_on_its_card() {
    let plain = Take::new(json!({}));
    assert_eq!(shown(plain.ws.path(), &plain.item), plain.item.thumbnail, "one that hides nothing has it");

    let cut = Take::new(json!({}));
    cut.cut(A_CUT);
    assert_eq!(shown(cut.ws.path(), &cut.item), None);

    let unreadable = Take::new(json!({}));
    unreadable.cut("{");
    assert_eq!(shown(unreadable.ws.path(), &unreadable.item), None);

    let faces = Take::new(blurred());
    assert_eq!(shown(faces.ws.path(), &faces.item), None);
}

#[test]
fn a_still_is_taken_where_nothing_is_cut() {
    // white while it was cut (from 2 to 4 s), dark before, grey after
    let mut t = Take::new(json!({}));
    t.cut(A_CUT);
    if !t.film(|ms| {
        if ms < 2_000 {
            40
        } else if ms < 4_000 {
            255
        } else {
            150
        }
    }) {
        return;
    }
    let (done, stills) = t.stills();
    assert_eq!((done, stills.len()), (Some(true), 1));
    let (file, grey) = stills[0].clone();
    assert!((140..=160).contains(&grey), "a picture of the show after the cut, not black or white: {grey}");
    // it's the card's from now on
    t.item.thumbnail = Some(file.clone());
    assert_eq!(shown(t.ws.path(), &t.item), Some(file));
}

#[test]
fn a_take_cut_all_through_has_a_still_with_nothing_of_it() {
    let t = Take::new(json!({}));
    t.cut(r#"{"cuts": [{"from_ms": 0}]}"#);
    if !t.film(|_| 200) {
        return;
    }
    let (_, stills) = t.stills();
    assert!(!stills.is_empty() && stills.iter().all(|s| s.1 <= 2), "{stills:?}");
}

#[test]
fn a_still_from_before_the_take_changed_isnt_shown_and_the_one_made_again_is_another_file() {
    let mut t = Take::new(json!({}));
    t.cut(r#"{"cuts": [{"from_ms": 5000, "to_ms": 5500}]}"#);
    if !t.film(|_| 150) {
        return;
    }
    let old = t.stills().1[0].0.clone();
    t.item.thumbnail = Some(old.clone());
    t.cut(A_CUT);
    assert_eq!(shown(t.ws.path(), &t.item), None);
    let new = t.stills().1[0].0.clone();
    assert_ne!(new, old);
    t.item.thumbnail = Some(new.clone());
    assert_eq!(shown(t.ws.path(), &t.item), Some(new));
}

#[test]
fn a_take_with_blurred_faces_has_a_covered_still_first_then_one_with_its_faces_looked_for() {
    let mut t = Take::new(blurred());
    if !t.film(|_| 150) {
        return;
    }
    let (done, stills) = t.stills();
    assert_eq!((done, stills.len()), (Some(true), 2), "{stills:?}");
    // either is fine on the card meanwhile
    for (file, _) in stills {
        t.item.thumbnail = Some(file.clone());
        assert_eq!(shown(t.ws.path(), &t.item), Some(file));
    }
}

#[test]
fn when_the_faces_cant_be_found_the_card_keeps_the_covered_still() {
    let mut t = Take::new(blurred());
    if !t.film(|_| UNFINDABLE) {
        return;
    }
    let (done, stills) = t.stills();
    assert_eq!((done, stills.len()), (Some(false), 1), "only the covered one is made: {stills:?}");
    t.item.thumbnail = Some(stills[0].0.clone());
    assert_eq!(shown(t.ws.path(), &t.item), Some(stills[0].0.clone()));
}
