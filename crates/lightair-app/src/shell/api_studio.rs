//! Remote API methods for Studio mode and the privacy cut (docs/remote-api.md): `staging.swap`,
//! `staging.quick`, `staging.preview`, `staging.tbar`, `transition.quick_set`, `privacy.get`
//! and `privacy.set`. (`staging.get`, `.enable`, `.stage` and `.take` are in `phones.rs`.)

use crate::gpui::Context;
use lightair_host::program::privacy;
use lightair_model::{Command, TransitionSettings};
use lightair_remote::{ApiError, Call, Reply};
use serde_json::{Value, json};

use super::StudioWindow;
use super::remote::{num, scene_by, text};

impl StudioWindow {
    pub(super) fn studio_api(&mut self, call: &Call, cx: &mut Context<Self>) -> Option<Reply> {
        Some(match call.method.as_str() {
            "staging.swap" => self.api_staged(cx).map(|_| self.swap(cx)).map(|_| self.staging_json(cx)),
            "staging.quick" => self.api_quick(call, cx),
            "staging.preview" => self.api_staged(cx).map(|_| self.preview_transition(cx)).map(|_| self.staging_json(cx)),
            "staging.tbar" => self.api_tbar(call, cx),
            "transition.quick_set" => self.api_quick_set(call, cx),
            "privacy.get" => Ok(self.privacy_json(cx)),
            "privacy.set" => self.api_privacy_set(call, cx),
            _ => return None,
        })
    }

    /// Studio mode on and a scene cued, or why not.
    fn api_staged(&self, cx: &Context<Self>) -> Result<(), ApiError> {
        if !self.cue_scenes {
            return Err(ApiError::state("Studio mode is off."));
        }
        if self.cued_scene(cx).is_none() {
            return Err(ApiError::state("Nothing is staged."));
        }
        Ok(())
    }

    /// A quick transition's number, 1 to 4, as the slot 0 to 3.
    fn quick_index(p: &Value) -> Result<usize, ApiError> {
        match p.get("index").and_then(Value::as_u64) {
            Some(n @ 1..=4) => Ok(n as usize - 1),
            _ => Err(ApiError::invalid("`index` is 1 to 4")),
        }
    }

    fn api_quick(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let i = Self::quick_index(&call.params)?;
        self.api_staged(cx)?;
        self.take_with(Some(i), cx);
        Ok(self.staging_json(cx))
    }

    fn api_tbar(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        self.api_staged(cx)?;
        if self.studio.read(cx).workspace().program.is_none() {
            return Err(ApiError::state("Nothing is on air to mix with."));
        }
        let position = num(p, "position").ok_or_else(|| ApiError::invalid("`position` is 0 to 1"))?;
        if !(0.0..=1.0).contains(&position) {
            return Err(ApiError::invalid("`position` is 0 to 1"));
        }
        self.tbar_hold(position as f32, cx);
        if p.get("release").and_then(Value::as_bool).unwrap_or(true) {
            self.tbar_up(cx);
        }
        Ok(self.staging_json(cx))
    }

    fn api_quick_set(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let i = Self::quick_index(p)?;
        let w = self.studio.read(cx).workspace().clone();
        let base = w.quick_transitions[i];
        let kind = text(p, "kind").map(super::api_mixer::transition_kind).transpose()?;
        let dir = text(p, "direction").map(super::api_mixer::direction).transpose()?;
        let duration = p.get("duration_ms").and_then(Value::as_u64).map(|d| d.min(5000) as u32);
        let settings = TransitionSettings {
            kind: kind.unwrap_or(base.kind),
            duration_ms: duration.unwrap_or(base.duration_ms),
            direction: dir.unwrap_or(base.direction),
        };
        self.remote_exec(call.client, "Change quick transition", vec![Command::SetQuickTransition { index: i as u8, settings }], cx)?;
        Ok(self.staging_json(cx))
    }

    /// The cut as clients see it.
    pub(super) fn privacy_json(&self, cx: &Context<Self>) -> Value {
        let w = self.studio.read(cx).workspace();
        let cut = privacy::get();
        // what it shows, as the options say when it's off
        let slate = cut.map_or_else(|| self.privacy_slate(w), |c| c.slate);
        let mute = cut.map_or(self.prefs.privacy.mute, |c| c.mute);
        json!({
            "on": cut.is_some(),
            "show": if slate.is_some() { "slate" } else { "black" },
            "slate": slate.and_then(|s| w.scene(s)).map(|s| json!({"id": s.id, "name": s.name})),
            "mute": mute,
        })
    }

    fn api_privacy_set(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let w = self.studio.read(cx).workspace().clone();
        let slate = match text(p, "slate") {
            Some("" | "black") => Some(None),
            Some(key) => Some(Some(scene_by(&w, key)?.id)),
            None => None,
        };
        let mute = p.get("mute").and_then(Value::as_bool);
        if slate.is_some() || mute.is_some() {
            self.prefs.privacy.slate = slate.map_or(self.prefs.privacy.slate, |s| s.is_some());
            if let Some(Some(id)) = slate {
                self.prefs.privacy.slate_scene = Some(id);
            }
            self.prefs.privacy.mute = mute.unwrap_or(self.prefs.privacy.mute);
            let _ = crate::prefs::save_to(&crate::prefs::path(), &self.prefs);
        }
        let on = p.get("on").and_then(Value::as_bool).unwrap_or_else(|| self.privacy_on());
        self.set_privacy(on, cx);
        Ok(self.privacy_json(cx))
    }
}
