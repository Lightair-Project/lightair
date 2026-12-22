//! Baking compositions: a composition clip drawn once into a video with alpha that travels with
//! the project, so a phone or tablet (which has no browser) plays it, and so does any Lightair
//! where Chromium isn't bundled (docs/plans/editor-compositions.md §3.6).
//!
//! The bake goes in the composition's own folder, under `.lightair/` (left out of its hash, so
//! baking doesn't change what it's a bake of), keyed by `CompositionInfo::bake_key`: the
//! composition's hash and the values it was drawn with: one bake for each set of values its
//! clips use. HEVC with alpha on macOS (the phones decode it in hardware),
//! VP9 with alpha in WebM elsewhere; no sound (a composition's sound is mixed from its own
//! files, which travel with it).

use std::path::PathBuf;

use lightair_model::Id;
use lightair_render::exporter::{ExportSettings, PRESETS};
use lightair_render::sequence::{Clip, MediaKind, Project};

use super::{Done, EditSession, compositions};
use gpui_kit::Context;

/// The bake's settings here.
fn settings() -> Option<ExportSettings> {
    let name = if cfg!(target_os = "macos") { "HEVC (transparent)" } else { "WebM (transparent)" };
    let mut s = PRESETS.iter().find(|(n, _, _)| *n == name).map(|(_, _, s)| *s)?;
    s.audio = None;
    Some(s)
}

impl EditSession {
    /// Bakes the composition medium `id` in the background, once for each set of values its
    /// clips draw it with (`Done::Baked` as each is done). Bakes that are current already are
    /// kept.
    pub fn bake_composition(&mut self, id: Id, cx: &mut Context<Self>) {
        let Some(pr) = self.project.as_ref() else { return };
        let Some(m) = pr.media(id).filter(|m| m.kind == MediaKind::Composition).cloned() else { return };
        let Some(info) = m.composition.clone() else { return };
        let project_values = lightair_render::variables::values_of(&pr.variables, &pr.values);
        // each clip's values, as the renderer fills them (bindings and `{{ }}` included)
        let mut wanted: Vec<lightair_render::variables::Values> = Vec::new();
        for c in pr.canvases.iter().flat_map(|c| c.sequence.tracks.iter()).flat_map(|t| t.clips.iter()) {
            if c.media != id || c.content.is_some() {
                continue;
            }
            let v = lightair_render::variables::composition_values(&m, c, &project_values);
            if !wanted.contains(&v) {
                wanted.push(v);
            }
        }
        if wanted.is_empty() {
            wanted.push(lightair_render::variables::composition_values(
                &m,
                &Clip::new(id, 0, m.duration_ms),
                &project_values,
            ));
        }
        let Some(settings) = settings() else { return };
        let mut started = 0;
        for values in wanted {
            if info.bake_for(&m.path, &values).is_some_and(|p| p.is_file()) {
                continue;
            }
            self.bake_one(&m, &info, values, settings);
            started += 1;
        }
        if started > 0 {
            self.note = Some(format!("Baking “{}” for phones…", m.name).into());
            cx.notify();
        }
    }

    /// One bake of `m` drawn with `values`, on a thread of its own.
    fn bake_one(
        &self,
        m: &lightair_render::sequence::Media,
        info: &lightair_render::sequence::CompositionInfo,
        values: lightair_render::variables::Values,
        settings: ExportSettings,
    ) {
        let id = m.id;
        let key = info.bake_key(&values);
        let ext = if cfg!(target_os = "macos") { "mov" } else { "webm" };
        let rel = PathBuf::from(".lightair").join(format!("bake-{key}.{ext}"));
        let out = m.path.join(&rel);
        let folder = m.path.clone();
        // one clip filling a canvas the composition's own size and rate
        let (n, d) = info.fps;
        let mut p = Project::new(&m.name, (m.width, m.height), (n as f64 / d.max(1) as f64).round().max(1.0) as u32);
        let canvas = p.canvases[0].id;
        let len = m.duration_ms.max(1);
        let mut media = m.clone();
        // the bake is made from the composition itself, never from an older bake
        if let Some(c) = media.composition.as_mut() {
            c.bakes.clear();
        }
        p.add_media(media);
        if let Some(c) = p.canvases.iter_mut().find(|c| c.id == canvas) {
            c.sequence.fps = n as f64 / d.max(1) as f64;
        }
        let placed = p.seq_mut(canvas).and_then(|mut s| s.place(id, 0, Some(0)));
        if let (Some(clip_id), Some(c)) = (placed, p.canvases.iter_mut().find(|c| c.id == canvas)) {
            for t in c.sequence.tracks.iter_mut() {
                for c in t.clips.iter_mut().filter(|c| c.id == clip_id) {
                    c.values = values.clone();
                    c.bind.clear();
                }
            }
        }
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("composition-bake".into())
            .spawn(move || {
                let result = (|| {
                    if let Some(dir) = out.parent() {
                        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    }
                    // drawn frame-exact in a render process (render_process.rs)
                    let c = p.canvases.iter().find(|c| c.id == canvas).ok_or("the bake's canvas went missing")?;
                    let job = super::render_process::Job {
                        name: &p.name,
                        media: &p.media,
                        seq: &c.sequence,
                        compounds: &[],
                        multicams: &[],
                        variables: &[],
                        values: &Default::default(),
                    };
                    let written = super::render_process::export(job, &out, &settings, (0, len), |_| true)?;
                    let rel = written.strip_prefix(&folder).map(PathBuf::from).unwrap_or(rel);
                    Ok((rel, key))
                })();
                let _ = tx.send(Done::Baked(id, result));
            })
            .ok();
    }

    /// On each `BakeTick`: once the project has kept the same revision for two ticks (about
    /// 10 s without a change) and nothing plays or exports, its compositions' out-of-date bakes
    /// are made, so a phone gets them the next time it opens the project.
    pub(super) fn bake_when_still(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEEN: AtomicU64 = AtomicU64::new(u64::MAX);
        static DONE: AtomicU64 = AtomicU64::new(u64::MAX);
        let rev = self.revision ^ self.project.as_ref().map_or(0, |p| p.id.0.as_u128() as u64);
        if SEEN.swap(rev, Ordering::Relaxed) != rev || DONE.load(Ordering::Relaxed) == rev {
            return;
        }
        if self.playing.is_some() || self.exporting.is_some() {
            return;
        }
        let has = self.project.as_ref().is_some_and(|p| p.media.iter().any(|m| m.kind == MediaKind::Composition));
        DONE.store(rev, Ordering::Relaxed);
        if has && compositions::source().is_some() {
            self.bake_all(cx);
        }
    }

    /// Every composition medium in the project baked (before it's sent to a phone).
    pub fn bake_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<Id> = self
            .project
            .as_ref()
            // (a raw take's widgets are as long as the take and drawn from their data: baked only
            // when asked for)
            .map(|p| {
                let mine =
                    |m: &&lightair_render::sequence::Media| m.kind == MediaKind::Composition && !m.is_recorded_widget();
                p.media.iter().filter(mine).map(|m| m.id).collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.bake_composition(id, cx);
        }
    }
}
