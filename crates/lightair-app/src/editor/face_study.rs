//! A recorded camera's faces and skin studied once, for the looks on its clips (Beauty, Relight):
//! the desktop's face tracker run over the whole file at Live's analysis size (720 on its short
//! side), each frame's face points and multiclass segmentation written beside the matte
//! (`lightair_render::looks::study`). A clip with a look on a medium not studied yet gets it
//! studied; its effect row shows how far it's got, as the background's does.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;
use lightair_model::Id;
use lightair_render::looks::study;
use lightair_render::sequence::{Media, MediaKind};

use super::{Done, EditSession};

/// The looks that need a camera's faces.
pub(super) const FACE_LOOKS: [&str; 2] = ["studio.beauty", "studio.light"];

/// The studies going on (by medium: how far, and its stop), and those that couldn't be done.
#[derive(Default)]
pub(super) struct FaceStudies {
    pub jobs: HashMap<Id, (f32, Arc<AtomicBool>)>,
    pub failed: HashMap<Id, String>,
}

impl EditSession {
    /// Media under a clip with a face look on, not studied yet: studied.
    pub(super) fn want_face_studies(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<Media> = self
            .seq()
            .map(|s| {
                s.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter().map(move |c| (t, c)))
                    .filter(|(t, c)| {
                        c.effects.iter().chain(t.effects.iter()).any(|e| e.on && FACE_LOOKS.contains(&e.kind.as_str()))
                    })
                    .filter_map(|(_, c)| self.medium(c.media).cloned())
                    .filter(|m| m.kind == MediaKind::Video)
                    .collect()
            })
            .unwrap_or_default();
        for m in wanted {
            if self.face_studies.jobs.contains_key(&m.id)
                || self.face_studies.failed.contains_key(&m.id)
                || study::studied(&m)
            {
                continue;
            }
            self.study_faces(m, cx);
        }
    }

    fn study_faces(&mut self, m: Media, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        self.face_studies.jobs.insert(m.id, (0.0, stop.clone()));
        let tx = self.tx.clone();
        let id = m.id;
        std::thread::spawn(move || {
            let r = run(&m, &stop, |f| {
                let _ = tx.send(Done::FacesStudying(id, f));
            });
            let r = if stop.load(Ordering::Relaxed) { Err(String::new()) } else { r };
            let _ = tx.send(Done::FacesStudied(id, r));
        });
        cx.notify();
    }

    pub(super) fn take_faces_studying(&mut self, media: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(j) = self.face_studies.jobs.get_mut(&media) {
            j.0 = f;
            cx.notify();
        }
    }

    pub(super) fn take_faces_studied(&mut self, media: Id, r: Result<(), String>, cx: &mut Context<Self>) {
        self.face_studies.jobs.remove(&media);
        match r {
            Ok(()) => {
                // drawn again with it
                self.seq_stale = true;
                self.request(self.playhead);
            }
            Err(e) if e.is_empty() => {}
            Err(e) => {
                self.face_studies.failed.insert(media, e);
            }
        }
        cx.notify();
    }

    /// How far clip `media`'s study has got (None: not being studied), or why it couldn't be.
    pub(super) fn face_study_state(&self, media: Id) -> (Option<f32>, Option<String>) {
        (self.face_studies.jobs.get(&media).map(|j| j.0), self.face_studies.failed.get(&media).cloned())
    }
}

impl EditSession {
    /// Media under a clip with Face blur on (and the source viewer's), not studied yet: every
    /// face in them found. Until then those clips' whole pictures are hidden.
    pub(super) fn want_blur_studies(&mut self, cx: &mut Context<Self>) {
        use lightair_render::face_blur;
        let mut wanted = self.view().map(face_blur::wanted).unwrap_or_default();
        wanted.extend(self.source_media().filter(|m| face_blur::was_on(m).is_some()).cloned());
        for m in wanted {
            if self.blur_studies.jobs.contains_key(&m.id)
                || self.blur_studies.failed.contains_key(&m.id)
                || !face_blur::studyable(&m)
                || face_blur::studied(&m)
            {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            self.blur_studies.jobs.insert(m.id, (0.0, stop.clone()));
            self.note = Some(format!("Hidden while its faces are found: “{}”", m.name).into());
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let mut shown = 0u32;
                let r = face_blur::study(&m, |f| {
                    let pct = (f * 100.0) as u32;
                    if pct > shown {
                        shown = pct;
                        let _ = tx.send(Done::BlurStudying(m.id, f));
                    }
                    !stop.load(Ordering::Relaxed)
                });
                let _ = tx.send(Done::BlurStudied(m.id, r));
            });
            cx.notify();
        }
    }

    pub(super) fn take_blur_studying(&mut self, media: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(j) = self.blur_studies.jobs.get_mut(&media) {
            j.0 = f;
            cx.notify();
        }
    }

    pub(super) fn take_blur_studied(&mut self, media: Id, r: Result<(), String>, cx: &mut Context<Self>) {
        self.blur_studies.jobs.remove(&media);
        let name = self.medium(media).map(|m| m.name.clone()).unwrap_or_default();
        match r {
            Ok(()) => {
                self.note = Some(format!("The faces in “{name}” are blurred.").into());
                // drawn again with them, and its filmstrip
                self.seq_stale = true;
                self.request(self.playhead);
                self.source_again();
                self.want_strips();
            }
            Err(e) if e.is_empty() => {}
            Err(e) => {
                tracing::warn!(%e, name, "Face blur");
                let why = format!("{e} Its whole picture stays hidden while Face blur is on.");
                self.note = Some(why.clone().into());
                self.blur_studies.failed.insert(media, why);
            }
        }
        cx.notify();
    }

    /// How far finding every face in clip `media` has got (`None`: not being done), or why it
    /// couldn't be.
    pub(super) fn blur_study_state(&self, media: Id) -> (Option<f32>, Option<String>) {
        (self.blur_studies.jobs.get(&media).map(|j| j.0), self.blur_studies.failed.get(&media).cloned())
    }
}

/// The whole of `m` studied: each frame at its own rate given to the face tracker and what it
/// found written down. `progress(fraction)` as it goes.
fn run(m: &Media, stop: &AtomicBool, mut progress: impl FnMut(f32)) -> Result<(), String> {
    let p = lightair_render::media::probe(&m.path).map_err(|e| e.to_string())?;
    let fps = if p.fps > 1.0 && p.fps < 241.0 { p.fps } else { 30.0 };
    let k = (720.0 / p.width.min(p.height).max(1) as f32).min(1.0);
    let (w, h) = ((((p.width as f32) * k) as u32).max(2) & !1, (((p.height as f32) * k) as u32).max(2) & !1);
    let tracker = lightair_host::tracker::FaceTracker::new().ok_or("The face tracker isn't installed.")?;
    // the multiclass segmentation on every frame given, no person mask
    tracker.segmentation(true, false, true, None);
    let mut reader = lightair_render::media::backend().video(&m.path, 0, fps, (w, h)).map_err(|e| e.to_string())?;
    let mut out = study::Writer::create(m, fps, 0.0).map_err(|e| e.to_string())?;
    let total = (m.duration_ms as f64 / 1000.0 * fps).max(1.0);
    let (mut buf, mut n, mut faces, mut masks) = (Vec::new(), 0u64, 0u64, 0u64);
    let mut last = study::Frame::default();
    let mut shown = 0u32;
    while reader.next(&mut buf) {
        if stop.load(Ordering::Relaxed) {
            out.abandon();
            return Err(String::new());
        }
        n += 1;
        let bgra: Vec<u8> = buf.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        let ts = (n as f64 * 1e9 / fps) as i64;
        // given until it's taken, then waited for (a frame it can't analyse keeps the last one's)
        let (mut face, mut seg) = (None, None);
        for _ in 0..400 {
            // SAFETY: `bgra` holds `h` rows of `w` BGRA pixels
            unsafe { tracker.submit(bgra.as_ptr(), w as usize * 4, w, h, n, ts) };
            std::thread::sleep(std::time::Duration::from_millis(3));
            if face.is_none() {
                face = tracker.raw_face(&mut faces);
            }
            if seg.is_none() {
                seg = tracker.raw_mask(false, &mut masks);
            }
            if face.is_some() && seg.is_some() {
                break;
            }
        }
        let mut f = last.clone();
        if let Some(face) = face {
            f.found = face.found;
            f.points = face.points;
            f.size = face.size;
        }
        if let Some(s) = seg {
            f.seg = s.bytes;
            f.seg_size = s.size;
        }
        out.push(&f).map_err(|e| e.to_string())?;
        last = f;
        let pct = (n as f64 / total * 100.0) as u32;
        if pct > shown {
            shown = pct;
            progress((n as f64 / total).min(1.0) as f32);
        }
    }
    if n == 0 {
        out.abandon();
        return Err("Its pictures couldn't be read.".into());
    }
    out.finish().map(|_| ()).map_err(|e| e.to_string())
}
