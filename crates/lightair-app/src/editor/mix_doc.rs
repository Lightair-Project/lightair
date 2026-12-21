//! The Editor's sound as Live's mixer sees it (docs/plans/live-editor-shared.md, S1): its tracks
//! with sound as a workspace's tracks, its master fader as the master, so the one mixer
//! (`crate::mixer`) draws both. What the mixer changes comes back as Live's commands and is made
//! here a change to the project: one step to undo, as any other edit.

use std::sync::Arc;

use gpui_kit::*;
use lightair_model::{Command, Effect, Id, MixerStrip, Track, Workspace};
use lightair_render::sequence::{ClipEffect, MediaKind, Sequence, TrackKind};

use super::EditSession;

/// The project's mixer as last made, and the revision it was made from.
#[derive(Default)]
pub(crate) struct MixCache {
    made: Option<(u64, Arc<Workspace>)>,
}

/// The tracks a mixer shows: sound tracks, and picture tracks whose clips have sound.
pub(super) fn sounding_tracks(seq: &Sequence, has_sound: impl Fn(Id) -> bool) -> Vec<usize> {
    seq.tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind == TrackKind::Audio || t.clips.iter().any(|c| !c.muted && has_sound(c.media)))
        .map(|(i, _)| i)
        .collect()
}

fn as_effect(e: &ClipEffect) -> Effect {
    // (a plugin by its own name)
    let name = match e.settings.get("name").and_then(serde_json::Value::as_str) {
        Some(n) if e.kind == lightair_render::plugin_host::KIND => n.to_string(),
        _ => lightair_model::catalog::def(&e.kind).map_or_else(|| e.kind.clone(), |d| d.name.to_string()),
    };
    Effect {
        id: e.id,
        name,
        kind: e.kind.clone(),
        enabled: e.on,
        settings: serde_json::Value::Object(e.settings.clone()),
    }
}

fn as_clip_effect(e: &Effect) -> ClipEffect {
    ClipEffect {
        id: e.id,
        kind: e.kind.clone(),
        settings: e.settings.as_object().cloned().unwrap_or_default(),
        on: e.enabled,
    }
}

impl EditSession {
    /// Changes to the project so far (the mixer draws again after one).
    pub(crate) fn mixer_revision(&self) -> u64 {
        self.revision
    }

    /// The mixer asked for an effect's settings, or to add one to a strip.
    pub(crate) fn mixer_request(&mut self, req: crate::studio::UiRequest, cx: &mut Context<Self>) {
        use crate::studio::UiRequest;
        match req {
            UiRequest::OpenEffect(_, effect) => {
                self.open_fx = if self.open_fx == Some(effect) { None } else { Some(effect) };
                self.mixer_adding = None;
            }
            UiRequest::AddEffect(MixerStrip::Track(track)) => {
                self.mixer_adding = if self.mixer_adding == Some(track) { None } else { Some(track) };
                self.open_fx = None;
            }
            UiRequest::AddEffect(_) => {}
        }
        cx.notify();
    }

    /// The project's sound as a workspace for the mixer (made again only after a change).
    pub(crate) fn mixer_workspace(&self) -> Arc<Workspace> {
        if let Some((rev, ws)) = self.mix_cache.borrow().made.as_ref()
            && *rev == self.revision
        {
            return ws.clone();
        }
        let ws = Arc::new(self.make_mixer_workspace());
        self.mix_cache.borrow_mut().made = Some((self.revision, ws.clone()));
        ws
    }

    fn make_mixer_workspace(&self) -> Workspace {
        let mut ws = Workspace::new("");
        let Some(view) = self.view() else { return ws };
        let seq = view.seq;
        let has_sound = |m: Id| view.media(m).is_some_and(|m| m.kind == MediaKind::Audio || !m.audio.is_empty());
        for i in sounding_tracks(seq, has_sound) {
            let t = &seq.tracks[i];
            let mut track = Track::new(super::docked::track_name(seq, i), t.id);
            track.id = t.id;
            track.volume_db = t.gain_db;
            track.muted = t.muted;
            track.pan = t.pan;
            track.trim_db = t.trim_db;
            track.invert = t.invert;
            track.mono = t.mono;
            track.sync_ms = t.sync_ms;
            track.solo = t.solo;
            track.color = t.colour;
            track.effects = t.audio_effects.iter().map(as_effect).collect();
            ws.tracks.push(Arc::new(track));
        }
        ws.audio.master.volume_db = seq.master_db;
        ws
    }

    /// What the mixer did, made a change to the project.
    pub(crate) fn mixer_execute(&mut self, cmd: Command, cx: &mut Context<Self>) {
        self.change(|s| apply(s, &cmd), cx);
        // the strips' cards (an effect's settings) follow what's there
        if let Some(open) = self.open_fx
            && !self.seq().is_some_and(|s| s.tracks.iter().any(|t| t.audio_effects.iter().any(|e| e.id == open)))
        {
            self.open_fx = None;
        }
    }
}

/// `cmd` (the mixer's) applied to the sequence. What the Editor has no place for (routing,
/// buses, cue) is left alone: its mixer doesn't offer them.
fn apply(s: &mut lightair_render::sequence::SeqMut, cmd: &Command) {
    let track = |s: &mut lightair_render::sequence::SeqMut, id: Id| s.tracks.iter_mut().position(|t| t.id == id);
    match cmd {
        Command::Batch { commands, .. } => {
            for c in commands {
                apply(s, c);
            }
        }
        Command::SetTrackVolume { track: id, volume_db } => {
            if let Some(i) = track(s, *id) {
                s.tracks[i].gain_db = *volume_db;
            }
        }
        Command::SetTrackMuted { track: id, muted } => {
            if let Some(i) = track(s, *id) {
                s.tracks[i].muted = *muted;
            }
        }
        Command::UpdateTrack { track: t } => {
            if let Some(i) = track(s, t.id) {
                let e = &mut s.tracks[i];
                e.gain_db = t.volume_db;
                e.muted = t.muted;
                e.pan = t.pan;
                e.trim_db = t.trim_db;
                e.invert = t.invert;
                e.mono = t.mono;
                e.sync_ms = t.sync_ms;
                e.solo = t.solo;
                e.audio_effects = t.effects.iter().map(as_clip_effect).collect();
            }
        }
        Command::RenameTrack { track: id, name } | Command::RenameStrip { strip: MixerStrip::Track(id), name } => {
            if let Some(i) = track(s, *id) {
                s.tracks[i].name = (!name.trim().is_empty()).then(|| name.trim().to_string());
            }
        }
        Command::SetStripColor { strip: MixerStrip::Track(id), color } => {
            if let Some(i) = track(s, *id) {
                s.tracks[i].colour = *color;
            }
        }
        Command::UpdateMaster { master } => s.master_db = master.volume_db,
        Command::AddStripEffect { strip: MixerStrip::Track(id), effect, index } => {
            if let Some(i) = track(s, *id) {
                let list = &mut s.tracks[i].audio_effects;
                let at = index.unwrap_or(list.len()).min(list.len());
                list.insert(at, as_clip_effect(effect));
            }
        }
        Command::RemoveStripEffect { strip: MixerStrip::Track(id), effect } => {
            if let Some(i) = track(s, *id) {
                s.tracks[i].audio_effects.retain(|e| e.id != *effect);
            }
        }
        Command::SetStripEffectEnabled { strip: MixerStrip::Track(id), effect, enabled } => {
            if let Some(i) = track(s, *id)
                && let Some(e) = s.tracks[i].audio_effects.iter_mut().find(|e| e.id == *effect)
            {
                e.on = *enabled;
            }
        }
        Command::SetStripEffectSettings { strip: MixerStrip::Track(id), effect, settings } => {
            if let Some(i) = track(s, *id)
                && let Some(e) = s.tracks[i].audio_effects.iter_mut().find(|e| e.id == *effect)
            {
                e.settings = settings.as_object().cloned().unwrap_or_default();
            }
        }
        _ => {}
    }
}
