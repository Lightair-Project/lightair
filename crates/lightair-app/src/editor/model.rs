//! The Editor's model, apart from the window: the open project, the canvas shown, what's
//! picked, the playhead, undo and redo, and the edits the Remote API makes. It holds no GPUI
//! context and no Studio, so it can be made and driven on its own (tests, scripts); the
//! `EditSession` wraps it (it derefs to it) and adds the window's side: the renderer, the
//! player, panels and background work, which it brings up to date after each change.

use std::path::PathBuf;

use lightair_model::Id;
use lightair_render::sequence::{Media, Project, SeqMut, SeqRef, Sequence};

use super::{Owned, Version};

/// The model of an Editor session.
pub struct Model {
    pub(super) workspace: Option<PathBuf>,
    pub(super) project: Option<Project>,
    /// The steps back and forward, kept with shared parts (editor/steps.rs).
    pub(super) undo: super::steps::Steps,
    pub(super) redo: super::steps::Steps,
    /// The canvas shown (its tab), or a compound clip's sequence being edited.
    pub(super) canvas: Id,
    /// Inside a compound clip: the canvases (and compounds) it was opened from, outermost first.
    pub(super) compound_trail: Vec<Id>,
    /// The clips picked; `selected`, the one the inspector shows.
    pub(super) picked: Vec<Id>,
    pub(super) selected: Option<Id>,
    pub(super) playhead: u64,
    /// Linked clips (a video and its sound) go along with each other.
    pub(super) linkage: bool,
    /// The magnet: the main track keeps its clips end to end (an edit that opens a gap in it
    /// closes the gap, the clips on other tracks that belong to a clip going with it).
    pub(super) magnet: bool,
    /// The project before a field's drag began (the drag is one undo step, ending with it).
    pub(super) field_before: Option<Version>,
    /// Counts the project's changes.
    pub(super) revision: u64,
    /// An export running (how far it's got), and the exports finished since the Editor opened.
    pub(super) exporting: Option<f32>,
    pub(super) exports_done: Vec<super::docked::ExportDone>,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            workspace: None,
            project: None,
            undo: Default::default(),
            redo: Default::default(),
            canvas: Id::nil(),
            compound_trail: Vec::new(),
            picked: Vec::new(),
            selected: None,
            playhead: 0,
            linkage: true,
            magnet: crate::prefs::load_from(&crate::prefs::path()).editor.magnet,
            field_before: None,
            revision: 0,
            exporting: None,
            exports_done: Vec::new(),
        }
    }
}

impl Model {
    /// A model with `project` open (its first canvas shown), saved into `workspace` if given.
    #[allow(dead_code)] // (for tests and scripts that drive a model of their own)
    pub fn with_project(workspace: Option<PathBuf>, project: Project) -> Model {
        let canvas = project.canvases[0].id;
        Model { workspace, canvas, project: Some(project), ..Model::default() }
    }

    /// The canvas shown: its sequence.
    pub(super) fn seq(&self) -> Option<&Sequence> {
        // a canvas, or a compound clip being edited
        let p = self.project.as_ref()?;
        p.canvas(self.canvas).or_else(|| p.compound(self.canvas)).map(|c| &c.sequence)
    }

    /// The canvas shown, with the project's media.
    pub(super) fn view(&self) -> Option<SeqRef<'_>> {
        self.project.as_ref()?.seq(self.canvas)
    }

    /// The canvas shown, to change in place (no undo step: `apply` makes one).
    pub(super) fn seq_mut(&mut self) -> Option<SeqMut<'_>> {
        self.project.as_mut()?.seq_mut(self.canvas)
    }

    /// The canvas shown, its sequence alone, to change in place (no undo step).
    pub(super) fn sequence_mut(&mut self) -> Option<&mut Sequence> {
        let canvas = self.canvas;
        let p = self.project.as_mut()?;
        if p.canvas(canvas).is_some() {
            return p.canvas_mut(canvas).map(|c| &mut c.sequence);
        }
        p.compounds.iter_mut().find(|c| c.id == canvas).map(|c| &mut c.sequence)
    }

    /// The canvas shown's name (or the compound clip's being edited).
    pub(super) fn canvas_label(&self) -> Option<String> {
        let p = self.project.as_ref()?;
        p.canvas(self.canvas).or_else(|| p.compound(self.canvas)).map(|c| c.name.clone())
    }

    /// Following the speaker: each camera's sound track, in the canvas's camera order. A remote
    /// guest's camera is heard on their own voice's track; the other cameras take the sound
    /// tracks with clips that are left, in order.
    pub(super) fn follow_mics(&self) -> Vec<Id> {
        let (Some(seq), Some(shown)) = (self.sound_seq(), self.seq()) else { return Vec::new() };
        let with_sound: Vec<Id> = seq
            .tracks
            .iter()
            .filter(|t| t.kind == lightair_render::sequence::TrackKind::Audio && !t.clips.is_empty())
            .map(|t| t.id)
            .collect();
        let guest_of = |media: Id| self.medium(media).and_then(|m| m.guest()).map(|g| g.key);
        let voice_of = |key: &str| {
            seq.tracks
                .iter()
                .filter(|t| t.kind == lightair_render::sequence::TrackKind::Audio)
                .find(|t| t.clips.iter().any(|c| !c.muted && guest_of(c.media).as_deref() == Some(key)))
                .map(|t| t.id)
        };
        let cameras = shown.cameras();
        // no cameras known (a sequence that isn't a take's): every sound track with clips, in order
        if cameras.is_empty() {
            return with_sound;
        }
        let theirs: Vec<Option<Id>> = cameras.iter().map(|m| guest_of(*m).and_then(|k| voice_of(&k))).collect();
        let mut rest = with_sound.into_iter().filter(|t| !theirs.contains(&Some(*t)));
        theirs.iter().filter_map(|t| t.or_else(|| rest.next())).collect()
    }

    /// A medium of the project.
    pub(super) fn medium(&self, id: Id) -> Option<&Media> {
        self.project.as_ref()?.media(id)
    }

    /// The canvas shown, owned (for a thread).
    pub(super) fn owned(&self) -> Option<Owned> {
        let v = self.view()?;
        let mut seq = v.seq.clone();
        // (inside a scene: with the recording's sound under it, which is on the show's own tracks)
        if let Some((outer, scene)) = self.outer_scene() {
            let sound = lightair_render::scene_clips::sound_under(outer, scene, seq.duration_ms());
            seq.tracks.retain(|t| t.kind == lightair_render::sequence::TrackKind::Video || !t.clips.is_empty());
            seq.tracks.extend(sound);
        }
        Some(Owned {
            media: v.media.to_vec(),
            seq,
            compounds: v.compounds.to_vec(),
            multicams: v.multicams.to_vec(),
            variables: v.variables.to_vec(),
            values: v.values.clone(),
        })
    }

    /// Whether the open project is read-only (a newer Lightair made it).
    pub(super) fn read_only(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.is_newer())
    }

    /// The project as it is now, as an undo step.
    pub(super) fn version(&self) -> Option<Version> {
        let p = self.project.as_ref()?;
        Some(Version {
            media: p.media.clone(),
            proxies: p.proxies,
            canvases: p.canvases.clone(),
            compounds: p.compounds.clone(),
            multicams: p.multicams.clone(),
            variables: p.variables.clone(),
            values: p.values.clone(),
            canvas: self.canvas,
            files: Vec::new(),
        })
    }

    /// Whether the project is as `v` has it (compared in place, nothing copied).
    fn same_as(&self, v: &Version) -> bool {
        let Some(p) = self.project.as_ref() else { return false };
        p.proxies == v.proxies
            && self.canvas == v.canvas
            && v.media == p.media
            && v.canvases == p.canvases
            && v.compounds == p.compounds
            && v.multicams == p.multicams
            && v.variables == p.variables
            && v.values == p.values
            && v.files.is_empty()
    }

    /// Puts the project back as `v` had it, showing the canvas the change was on.
    pub(super) fn restore(&mut self, v: Version) {
        let Some(p) = &mut self.project else { return };
        p.media = v.media;
        p.proxies = v.proxies;
        p.canvases = v.canvases;
        p.compounds = v.compounds;
        p.multicams = v.multicams;
        p.variables = v.variables;
        p.values = v.values;
        self.canvas =
            if p.canvas(v.canvas).is_some() || p.compound(v.canvas).is_some() { v.canvas } else { p.canvases[0].id };
    }

    /// The clips a key for `prop` on `clip` goes on: the clip, and for its speed (with linkage
    /// on) the clips linked with it, so a picture and its sound keep in step.
    pub(super) fn keyed_clips(&self, clip: Id, prop: &str) -> Vec<Id> {
        if prop != "speed" || !self.linkage {
            return vec![clip];
        }
        let mut all = self.seq().map(|s| s.linked(clip)).unwrap_or_default();
        if !all.contains(&clip) {
            all.push(clip);
        }
        all
    }

    /// A change to the canvas shown, an undo step unless a field's drag holds it (the drag's
    /// end makes the step). False when nothing changed (or the project is read-only).
    pub(super) fn apply(&mut self, f: impl FnOnce(&mut SeqMut)) -> bool {
        if self.read_only() {
            return false;
        }
        let Some(before) = self.version() else { return false };
        let packed = self.main_packed();
        let Some(mut s) = self.seq_mut() else { return false };
        f(&mut s);
        self.keep_magnet(packed);
        self.step(before)
    }

    /// A change as `apply` makes it, but leaving the gaps it opens on the main track (lift:
    /// the magnet doesn't close them).
    pub(super) fn apply_keeping_gaps(&mut self, f: impl FnOnce(&mut SeqMut)) -> bool {
        if self.read_only() {
            return false;
        }
        let Some(before) = self.version() else { return false };
        let Some(mut s) = self.seq_mut() else { return false };
        f(&mut s);
        self.step(before)
    }

    /// Whether the magnet is on and the main track's clips are end to end now (what an edit
    /// should leave them as; a timeline that already has gaps is left as it is).
    pub(super) fn main_packed(&self) -> bool {
        self.magnet && self.seq().is_some_and(|s| s.main_is_packed())
    }

    /// The magnet on or off, and kept for the next session with the Editor's other choices.
    pub(super) fn set_magnet(&mut self, on: bool) {
        self.magnet = on;
        let mut p = crate::prefs::load_from(&crate::prefs::path());
        p.editor.magnet = on;
        let _ = crate::prefs::save_to(&crate::prefs::path(), &p);
    }

    /// After an edit made with the main track `packed`: closes the gap the edit opened in it.
    pub(super) fn keep_magnet(&mut self, packed: bool) {
        if packed && let Some(s) = self.sequence_mut() {
            s.close_main_gaps();
        }
    }

    /// A change to the project as a whole (its media, its canvases), as `apply`.
    pub(super) fn apply_project(&mut self, f: impl FnOnce(&mut Project)) -> bool {
        if self.read_only() {
            return false;
        }
        let Some(before) = self.version() else { return false };
        let Some(p) = &mut self.project else { return false };
        f(p);
        if p.canvas(self.canvas).is_none() && p.compound(self.canvas).is_none() {
            self.canvas = p.canvases[0].id;
            self.compound_trail.clear();
        }
        self.step(before)
    }

    /// A change nobody made (a guest's file arriving in place of its stand-in): saved, not an
    /// undo step.
    pub(super) fn apply_unrecorded(&mut self, f: impl FnOnce(&mut Project)) -> bool {
        if self.read_only() {
            return false;
        }
        let Some(before) = self.version() else { return false };
        let Some(p) = &mut self.project else { return false };
        f(p);
        self.keep_covered(&before);
        true
    }

    /// A change to a file outside the project (a composition's page) made as one undo step,
    /// with the project's change it brings (its medium read again): `before` is the project
    /// before either.
    pub(super) fn step_with_file(&mut self, mut before: Version, file: super::FileEdit) {
        before.files = vec![file];
        self.undo.push(before);
        self.redo.clear();
    }

    /// What goes with an edit's clips, part of the same step (`Project::settle`): a raw recording's sound
    /// with its scenes, and what its privacy cuts covered `before`, or the edit brought, covered still.
    pub(super) fn keep_covered(&mut self, before: &Version) {
        let was = lightair_render::covers::Before { canvases: &before.canvases, compounds: &before.compounds };
        if self.project.as_mut().is_some_and(|p| p.settle(&was)) {
            tracing::info!("what goes with the edit's scenes and privacy cuts went along");
        }
    }

    /// The undo step for a change from `before`, if something changed.
    fn step(&mut self, before: Version) -> bool {
        if self.same_as(&before) {
            if let Some(p) = &mut self.project {
                p.forget_acts();
            }
            return false;
        }
        self.keep_covered(&before);
        if self.field_before.is_none() {
            self.undo.push(before);
            self.redo.clear();
        }
        true
    }

    /// Undo (`back`) or redo one step: the project as it was, on the canvas the step was on.
    /// The step's name ("Split “Intro”"), or none when there was nothing to undo.
    pub(super) fn step_back(&mut self, back: bool) -> Option<String> {
        let now = self.version()?;
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let v = from.pop()?;
        let name = match v.files.first() {
            // a file the step changed (a composition's page): its own name
            Some(f) => f.name.clone(),
            None if back => super::docked::change_name(&v, &now),
            None => super::docked::change_name(&now, &v),
        };
        // the files it changed, as they were before it (undo) or after it (redo)
        for f in &v.files {
            if let Err(e) = std::fs::write(&f.path, if back { &f.before } else { &f.after }) {
                tracing::warn!(%e, file = %f.path.display(), "a file an undo step changed couldn't be written");
            }
        }
        // (now, as it was, but on the canvas the step is about: that's where redo goes back to;
        // with the files, which it changes again)
        to.push(Version { canvas: v.canvas, files: v.files.clone(), ..now });
        self.restore(v);
        Some(name)
    }

    /// A change made: a take's zooms put on the zoom track, the project saved, counted.
    pub(super) fn commit(&mut self) {
        let canvas = self.canvas;
        if let Some(p) = self.project.as_mut() {
            if let Some(mut s) = p.seq_mut(canvas) {
                s.absorb_take_zooms();
            }
            // written off this thread (the newest copy only); quitting waits for it
            if let Some(ws) = &self.workspace {
                let _ = p.save_soon(ws);
            }
        }
        self.revision += 1;
    }

    /// The clips picked, the inspector's one among them.
    pub(super) fn picked_clips(&self) -> Vec<Id> {
        let mut v = self.picked.clone();
        if let Some(s) = self.selected
            && !v.contains(&s)
        {
            v.push(s);
        }
        v
    }

    /// The Split command: what's picked under the playhead (else everything under it) split
    /// there, with its linked clips (linkage on); each linked group's right halves linked anew.
    pub(super) fn split_here(&mut self) {
        let t = self.playhead;
        let Some(seq) = self.seq() else { return };
        let under = |c: &Id| seq.clip(*c).is_some_and(|c| c.start_ms < t && t < c.end_ms());
        // what's picked under the playhead (else everything under it), linked clips along
        let mut targets: Vec<Id> = self.picked_clips().into_iter().filter(under).collect();
        if targets.is_empty() {
            targets = seq
                .tracks
                .iter()
                .filter(|tr| !tr.locked)
                .flat_map(|tr| tr.clips.iter())
                .filter(|c| c.start_ms < t && t < c.end_ms())
                .map(|c| c.id)
                .collect();
        } else if self.linkage {
            let linked: Vec<Id> = targets.iter().flat_map(|c| seq.linked(*c)).filter(under).collect();
            for c in linked {
                if !targets.contains(&c) {
                    targets.push(c);
                }
            }
        }
        // each linked group split together: its right halves linked anew
        let mut groups: Vec<(Option<Id>, Vec<Id>)> = Vec::new();
        for c in targets {
            let link = seq.clip(c).and_then(|c| c.link);
            match groups.iter_mut().find(|(l, _)| l.is_some() && *l == link) {
                Some((_, g)) => g.push(c),
                None => groups.push((link, vec![c])),
            }
        }
        self.edit(|s| {
            for (_, g) in &groups {
                super::tools::split_together(s, g, t);
            }
        });
    }

    /// Source ranges cut out of `clip` and (unless `alone`) out of the clips linked with it at
    /// the same moments on the timeline, so a picture and its sound stay in step; what's cut
    /// closes up on each track. How much of `clip` went (ms).
    pub(super) fn cut_with_links(s: &mut SeqMut, clip: Id, ranges: &[(u64, u64)], alone: bool) -> u64 {
        let Some(c) = s.clip(clip).cloned() else { return 0 };
        // a raw recording's sound, under its scenes: out of the scenes, and the sound follows
        if !alone && c.scene.is_some() && !c.is_scene() {
            let at = |src: u64| c.start_ms + c.rel_of(src.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64;
            let spans: Vec<(u64, u64)> = ranges.iter().map(|(a, b)| (at(*a), at(*b))).filter(|(a, b)| b > a).collect();
            if let Some(gone) = s.cut_scenes(clip, &spans) {
                return gone;
            }
        }
        // each range on the timeline, as the clip named plays it (worked out before anything moves)
        let at = |src: u64| {
            c.start_ms + c.rel_of(src.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64
        };
        let spans: Vec<(u64, u64)> = ranges.iter().map(|(a, b)| (at(*a), at(*b))).filter(|(a, b)| b > a).collect();
        let others: Vec<(Id, Vec<(u64, u64)>)> = if alone {
            Vec::new()
        } else {
            s.linked(clip)
                .into_iter()
                .filter(|l| *l != clip)
                .filter_map(|l| {
                    let lc = s.clip(l)?.clone();
                    // the same moments in the linked clip's file
                    let r: Vec<(u64, u64)> = spans
                        .iter()
                        .filter(|(t0, t1)| *t0 < lc.end_ms() && *t1 > lc.start_ms)
                        .filter_map(|(t0, t1)| {
                            let a = lc.source_at((*t0).max(lc.start_ms))?;
                            let b = if *t1 >= lc.end_ms() { lc.out_ms } else { lc.source_at(*t1)? };
                            (b > a).then_some((a, b))
                        })
                        .collect();
                    (!r.is_empty()).then_some((l, r))
                })
                .collect()
        };
        let removed = s.cut_out(clip, ranges);
        for (l, r) in others {
            s.cut_out(l, &r);
        }
        removed
    }
}
