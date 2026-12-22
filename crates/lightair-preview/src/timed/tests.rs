//! Face blur live never shows a picture whose faces weren't looked for: before the first look, when a
//! look fails or never ends, for a picture nothing can look at, and through the effects that keep a
//! picture. The face finder is the test's own: it's handed each look and answers when it says so.
//! Skipped without a GPU.

use std::sync::Arc;
use std::sync::mpsc::Receiver;

use serde_json::json;

use super::*;

const W: u32 = 320;
const H: u32 = 180;

/// A source with these effects on, and its picture's way through them.
struct Camera {
    gpu: Gpu,
    timed: Timed,
    source: Source,
    /// The looks asked for, and where their answers go.
    asked: Receiver<(u64, Vec<u8>, usize, usize)>,
    found: Arc<parking_lot::Mutex<VecDeque<Looked>>>,
}

impl Camera {
    fn new(effects: &[(&str, serde_json::Value)]) -> Option<Camera> {
        let Ok(gpu) = Gpu::new() else {
            eprintln!("no GPU here: skipped");
            return None;
        };
        let mut source = Source::new("Cam", lightair_model::kinds::CAMERA, json!({}));
        source.effects = effects.iter().map(|(kind, settings)| Effect::new(*kind, *kind, settings.clone())).collect();
        let (to, asked) = std::sync::mpsc::sync_channel(1);
        let found: Arc<parking_lot::Mutex<VecDeque<Looked>>> = Arc::default();
        let watch = Watch {
            to,
            found: found.clone(),
            given: 0,
            frames: 0,
            #[cfg(windows)]
            shrinker: lightair_host::buffers_small::Shrinker::new(),
        };
        let mut timed = Timed::default();
        timed.states.insert(source.id, State { watch: Some(watch), ..Default::default() });
        Some(Camera { gpu, timed, source, asked, found })
    }

    /// The finder answers the look it was last handed.
    fn answers(&self, faces: Option<Vec<[f32; 4]>>) {
        let (n, ..) = self.asked.try_iter().last().expect("a look was asked for");
        self.found.lock().push_back(Looked { n, faces, done: Instant::now() });
    }

    /// What's shown of `picture`: how much of its fine detail (0..1).
    fn shows(&mut self, picture: &bridge::Buffer) -> f32 {
        let shot = crate::buffer_gpu::shot(picture, false).unwrap();
        self.drawn(&shot, Some(picture))
    }

    fn drawn(&mut self, shot: &Shot, buffer: Option<&bridge::Buffer>) -> f32 {
        let (key, whole) = (self.source.id, [0.0, 0.0, 1.0, 1.0]);
        let out = self.timed.draw(&self.gpu, key, &self.source, shot, buffer, &HashMap::new(), whole);
        let Some(Shot { picture: Picture::Texture(t), .. }) = out else { panic!("nothing drawn") };
        // (into one that can be read back)
        let device = self.gpu.device();
        let to = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: t.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        run(&self.gpu, &Pass::new(device), &to, &[Draw::copy(&t)]);
        detail(&lightair_render::compose::read_texture(&to).unwrap())
    }
}

/// Upright stripes, two pixels each: a picture with something to see all over it.
fn stripes() -> Vec<u8> {
    (0..W * H)
        .flat_map(|i| if ((i % W) / 2).is_multiple_of(2) { [20, 20, 20, 255] } else { [220, 220, 220, 255] })
        .collect()
}

fn picture(bgra: &[u8]) -> bridge::Buffer {
    lightair_host::buffers::from_bgra(bgra, W, H).unwrap()
}

/// The share of the middle row's pixels beside a very different one, twice over (the stripes: 1).
fn detail(rgba: &[u8]) -> f32 {
    let at = |x: u32| rgba[((H / 2 * W + x) * 4) as usize] as i32;
    let edges = (0..W - 1).filter(|x| (at(*x) - at(x + 1)).abs() > 60).count();
    2.0 * edges as f32 / W as f32
}

const SEEN: f32 = 0.9;
const HIDDEN: f32 = 0.2;

#[test]
fn a_picture_shows_only_once_its_faces_were_looked_for() {
    let Some(mut cam) = Camera::new(&[(FACE_BLUR, json!({}))]) else { return };
    let stripes = picture(&stripes());
    assert!(cam.shows(&stripes) < HIDDEN, "nothing was looked at yet");
    // a face over the picture's left half
    cam.answers(Some(vec![[0.0, 0.0, 0.5, 1.0]]));
    let half = cam.shows(&stripes);
    assert!(half > 0.25 && half < 0.75, "the face is hidden and the rest shows: {half}");
    // made here, not captured: there's nothing to look at
    let Some(mut made) = Camera::new(&[(FACE_BLUR, json!({}))]) else { return };
    let shot = crate::buffer_gpu::shot(&stripes, false).unwrap();
    let texture = match &shot.picture {
        Picture::Texture(t) => t.clone(),
        #[cfg(target_os = "macos")]
        _ => crate::buffer_gpu::sampled(made.gpu.device(), &stripes).unwrap(),
        #[cfg(not(target_os = "macos"))]
        _ => unreachable!("a texture"),
    };
    let shot = Shot { picture: Picture::Texture(texture), ..shot };
    assert!(made.drawn(&shot, None) < HIDDEN, "one that can't be looked at");
}

#[test]
fn a_picture_whose_faces_couldnt_be_looked_for_is_hidden_whole() {
    let Some(mut cam) = Camera::new(&[(FACE_BLUR, json!({}))]) else { return };
    let stripes = picture(&stripes());
    cam.shows(&stripes);
    cam.answers(None);
    assert!(cam.shows(&stripes) < HIDDEN, "the finder failed");
    cam.answers(Some(Vec::new()));
    let seen = cam.shows(&stripes);
    assert!(seen > SEEN, "looked at again, and nobody there: {seen}");
}

#[test]
fn when_the_finder_never_answers_the_picture_is_hidden_and_stays_so() {
    let Some(mut cam) = Camera::new(&[(FACE_BLUR, json!({}))]) else { return };
    let stripes = picture(&stripes());
    cam.shows(&stripes);
    cam.answers(Some(Vec::new()));
    assert!(cam.shows(&stripes) > SEEN);
    // the last answer was longer ago than one counts for
    let Some(long_ago) = Instant::now().checked_sub(LOOK_LASTS * 2) else { return };
    let key = cam.source.id;
    cam.timed.states.get_mut(&key).unwrap().shown = Some(long_ago);
    for n in 0..MOST_HELD * 2 {
        let seen = cam.shows(&stripes);
        assert!(seen < HIDDEN, "picture {n} after it: {seen}");
    }
}

#[test]
fn a_frozen_or_delayed_picture_is_never_one_from_before_its_faces_were_looked_for() {
    // (listed before Face blur, as someone may have them)
    for keeps in [(FREEZE, json!({"frozen": true})), (DELAY, json!({"delay_ms": 500}))] {
        let Some(mut cam) = Camera::new(&[keeps.clone(), (FACE_BLUR, json!({}))]) else { return };
        // someone in the first picture; they've gone by the next ones, where no face is found
        let (someone, nobody) = (picture(&stripes()), picture(&[90, 90, 90, 255].repeat((W * H) as usize)));
        assert!(cam.shows(&someone) < HIDDEN, "{}", keeps.0);
        cam.answers(Some(vec![[0.0, 0.0, 1.0, 1.0]]));
        for n in 0..6 {
            let seen = cam.shows(&nobody);
            assert!(seen < HIDDEN, "{}, picture {n}: {seen}", keeps.0);
            cam.answers(Some(Vec::new()));
        }
    }
}
