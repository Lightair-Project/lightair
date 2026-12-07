//! Remote API methods for effects, transitions and the mixer (docs/mcp.md §5): `effects.*`,
//! `transition.*`, `audio.levels`, `audio.update`.

use std::sync::Arc;

use crate::gpui::Context;
use lightair_host::plugins::PluginInfo;
use lightair_model::catalog::{self, EffectDef};
use lightair_model::{
    Command, Direction, Effect, Id, MixerStrip, Stinger, TransitionKind, TransitionSettings, Workspace,
};
use lightair_remote::{ApiError, Call, Reply};
use serde_json::{Map, Value, json};

use super::StudioWindow;
use super::remote::{hex_colours, merged, need, num, object_by, pick, scene_by, source_by, text, track_by};

/// Whose effects a call is about: a source's (video) or a mixer strip's (audio).
#[derive(Clone, Copy)]
enum Target {
    Source(Id),
    /// A track's inserts, as the mixer's effects sheet changes them.
    Track(Id),
    /// A bus, mix or the master.
    Strip(MixerStrip),
}

impl Target {
    fn audio(self) -> bool {
        !matches!(self, Target::Source(_))
    }

    /// What it's called in answers.
    fn kind(self) -> &'static str {
        match self {
            Target::Source(_) => "source",
            Target::Track(_) | Target::Strip(MixerStrip::Track(_)) => "track",
            Target::Strip(MixerStrip::Bus(_)) => "bus",
            Target::Strip(MixerStrip::Mix(_)) => "mix",
            Target::Strip(MixerStrip::Master) => "master",
        }
    }

    fn id(self) -> Id {
        match self {
            Target::Source(id) | Target::Track(id) => id,
            Target::Strip(s) => s.id(),
        }
    }

    /// Its name and effects.
    fn find(self, w: &Workspace) -> Option<(String, Vec<Effect>)> {
        match self {
            Target::Source(id) => w.sources.get(&id).map(|s| (s.name.clone(), s.effects.clone())),
            Target::Track(id) | Target::Strip(MixerStrip::Track(id)) => {
                w.track(id).map(|t| (t.name.clone(), t.effects.clone()))
            }
            Target::Strip(MixerStrip::Bus(id)) => w.audio.bus(id).map(|b| (b.name.clone(), b.effects.clone())),
            Target::Strip(MixerStrip::Mix(id)) => w.audio.mix(id).map(|m| (m.name.clone(), m.effects.clone())),
            Target::Strip(MixerStrip::Master) => Some(("Master".into(), w.audio.master.effects.clone())),
        }
    }

    fn add(self, effect: Effect, index: Option<usize>) -> Command {
        match self {
            Target::Source(source) => Command::AddSourceEffect { source, effect, index },
            Target::Track(track) => Command::AddEffect { track, effect, index },
            Target::Strip(strip) => Command::AddStripEffect { strip, effect, index },
        }
    }

    fn remove(self, effect: Id) -> Command {
        match self {
            Target::Source(source) => Command::RemoveSourceEffect { source, effect },
            Target::Track(track) => Command::RemoveEffect { track, effect },
            Target::Strip(strip) => Command::RemoveStripEffect { strip, effect },
        }
    }

    fn enable(self, effect: Id, enabled: bool) -> Command {
        match self {
            Target::Source(source) => Command::SetSourceEffectEnabled { source, effect, enabled },
            Target::Track(track) => Command::SetEffectEnabled { track, effect, enabled },
            Target::Strip(strip) => Command::SetStripEffectEnabled { strip, effect, enabled },
        }
    }

    fn settings(self, effect: Id, settings: Value) -> Command {
        match self {
            Target::Source(source) => Command::SetSourceEffectSettings { source, effect, settings },
            Target::Track(track) => Command::SetEffectSettings { track, effect, settings },
            Target::Strip(strip) => Command::SetStripEffectSettings { strip, effect, settings },
        }
    }
}

fn effect_json(e: &Effect) -> Value {
    json!({"id": e.id, "name": e.name, "kind": e.kind, "enabled": e.enabled, "settings": e.settings})
}

/// An effect in a list by its id, name or kind (the first of that kind).
fn effect_by<'a>(effects: &'a [Effect], key: &str) -> Result<&'a Effect, ApiError> {
    pick(effects.iter(), key, |e| e.id, |e| e.name.as_str())
        .or_else(|| effects.iter().find(|e| e.kind == key))
        .ok_or_else(|| ApiError::not_found(format!("no effect {key} (effects.list shows them)")))
}

/// The catalog's entry for a kind, if it fits the target (video effects on sources, audio
/// effects and plugins on mixer strips).
fn def_for(kind: &str, audio: bool) -> Result<&'static EffectDef, ApiError> {
    let fits = |d: &&'static EffectDef| {
        if audio {
            d.kind == catalog::PLUGIN_KIND || catalog::AUDIO.iter().any(|a| a.kind == d.kind)
        } else {
            catalog::CATALOG.iter().any(|v| v.kind == d.kind)
        }
    };
    catalog::def(kind).filter(fits).ok_or_else(|| {
        let group = if audio { "audio" } else { "video" };
        ApiError::invalid(format!("no {group} effect kind {kind}: effects.kinds lists them"))
    })
}

/// A setting map's defaults as `{key: default}`.
/// An effect's settings with its colours (its catalog's colour controls) given as "#RRGGBB"
/// made the numbers it keeps.
fn colours_of(kind: &str, settings: &Value) -> Value {
    let keys: Vec<&str> = catalog::def(kind)
        .map(|d| {
            d.controls
                .iter()
                .filter_map(|c| match c {
                    catalog::Control::Colour { key, .. } => Some(*key),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    hex_colours(settings, &keys)
}

fn kind_json(d: &EffectDef) -> Value {
    json!({"kind": d.kind, "name": d.name, "settings": Value::Object(d.defaults())})
}

fn plugin_json(p: &PluginInfo) -> Value {
    json!({"format": p.format, "id": p.id, "name": p.name, "vendor": p.vendor})
}

/// The VST3 effects found by the last scan (the scan's cache file), without scanning.
fn cached_vst3() -> Vec<PluginInfo> {
    let file = crate::prefs::path().with_file_name("vst3-plugins.json");
    let Some(cache) = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return Vec::new();
    };
    let Some(bundles) = cache.get("bundles").and_then(Value::as_object) else { return Vec::new() };
    bundles
        .values()
        .filter_map(|b| b.get(1).cloned())
        .filter_map(|list| serde_json::from_value::<Vec<PluginInfo>>(list).ok())
        .flatten()
        .collect()
}

fn sorted(mut all: Vec<PluginInfo>) -> Arc<Vec<PluginInfo>> {
    all.sort_by_key(|p| (p.vendor.to_lowercase(), p.name.to_lowercase(), p.format.clone()));
    Arc::new(all)
}

fn kind_name(k: TransitionKind) -> &'static str {
    match k {
        TransitionKind::Cut => "cut",
        TransitionKind::Fade => "fade",
        TransitionKind::Move => "move",
        TransitionKind::Slide => "slide",
        TransitionKind::Wipe => "wipe",
        TransitionKind::Dip => "dip",
        TransitionKind::Stinger => "stinger",
        TransitionKind::Scene => "scene",
    }
}

fn transition_kind(s: &str) -> Result<TransitionKind, ApiError> {
    TransitionKind::ALL.into_iter().find(|k| kind_name(*k).eq_ignore_ascii_case(s)).ok_or_else(|| {
        ApiError::invalid(format!("no transition {s} (cut, fade, move, slide, wipe, dip, stinger, scene)"))
    })
}

fn direction(s: &str) -> Result<Direction, ApiError> {
    [Direction::Left, Direction::Right, Direction::Up, Direction::Down]
        .into_iter()
        .find(|d| d.as_str().eq_ignore_ascii_case(s))
        .ok_or_else(|| ApiError::invalid(format!("no direction {s} (left, right, up, down)")))
}

fn transition_json(t: &TransitionSettings) -> Value {
    json!({"kind": kind_name(t.kind), "duration_ms": t.duration_ms, "direction": t.direction.as_str()})
}

fn stinger_json(s: &Stinger) -> Value {
    json!({"path": s.path, "cut_ms": s.cut_ms})
}

fn scene_ref(w: &Workspace, id: Id) -> Value {
    json!({"id": id, "name": w.scene(id).map(|s| s.name.clone())})
}

/// `stinger`: absent (`None`), `null` (`Some(None)`: remove it) or `{path, cut_ms}`.
fn stinger_param(p: &Value) -> Result<Option<Option<Stinger>>, ApiError> {
    match p.get("stinger") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(s) => {
            let path = need(s, "path").map_err(|_| ApiError::invalid("`stinger.path` is needed (a video file)"))?;
            if !std::path::Path::new(path).is_file() {
                return Err(ApiError::invalid(format!("no video at {path}")));
            }
            let cut_ms = s.get("cut_ms").and_then(Value::as_u64).unwrap_or(0).min(60_000) as u32;
            Ok(Some(Some(Stinger { path: path.to_string(), cut_ms })))
        }
    }
}

/// `transition_scene`: absent, `null` (none of its own) or a scene's id or name.
fn transition_scene_param(w: &Workspace, p: &Value) -> Result<Option<Option<Id>>, ApiError> {
    match p.get("transition_scene") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(s)) if s.is_empty() => Ok(Some(None)),
        Some(Value::String(s)) => Ok(Some(Some(scene_by(w, s)?.id))),
        Some(_) => Err(ApiError::invalid("`transition_scene` is a scene's id or name")),
    }
}

/// dBFS as a number, silence as null.
fn db(v: f32) -> Value {
    if v.is_finite() { json!(v) } else { Value::Null }
}

impl StudioWindow {
    /// One of these methods' answer, or `None` (not one of them).
    pub(super) fn mixer_api(&mut self, call: &Call, cx: &mut Context<Self>) -> Option<Reply> {
        Some(match call.method.as_str() {
            "effects.kinds" => self.effects_kinds(&call.params, cx),
            "effects.list" => self.effects_list(&call.params, cx),
            "effects.add" => self.effects_add(call, cx),
            "effects.update" => self.effects_update(call, cx),
            "effects.remove" => self.effects_remove(call, cx),
            "effects.set" => self.effects_set(call, cx),
            "transition.get" => Ok(self.transition_get(cx)),
            "transition.set" => self.transition_set(call, cx),
            "audio.levels" => Ok(self.audio_levels(cx)),
            "audio.update" => self.audio_update(call, cx),
            _ => return None,
        })
    }

    /// The target a call names: `object` (+ `scene`) or `source` (video effects), `track`,
    /// `bus`, `mix` or `master: true` (audio effects).
    fn effect_target(&self, p: &Value, cx: &Context<Self>) -> Result<Target, ApiError> {
        let w = self.studio.read(cx).workspace().clone();
        if let Some(key) = text(p, "object") {
            let scene = self.scene_param(p, cx)?;
            let o = object_by(&scene, key)?;
            return o
                .source
                .map(Target::Source)
                .ok_or_else(|| ApiError::invalid(format!("{} is a group: groups have no effects", o.name)));
        }
        if let Some(key) = text(p, "source") {
            return Ok(Target::Source(source_by(&w, key)?.id));
        }
        if let Some(key) = text(p, "track") {
            return Ok(Target::Track(track_by(&w, key)?.id));
        }
        if let Some(key) = text(p, "bus") {
            let b = pick(w.audio.buses.iter(), key, |b| b.id, |b| b.name.as_str())
                .ok_or_else(|| ApiError::not_found(format!("no bus {key}")))?;
            return Ok(Target::Strip(MixerStrip::Bus(b.id)));
        }
        if let Some(key) = text(p, "mix") {
            let m = pick(w.audio.mixes.iter(), key, |m| m.id, |m| m.name.as_str())
                .ok_or_else(|| ApiError::not_found(format!("no mix {key}")))?;
            return Ok(Target::Strip(MixerStrip::Mix(m.id)));
        }
        if p.get("master").and_then(Value::as_bool) == Some(true) {
            return Ok(Target::Strip(MixerStrip::Master));
        }
        Err(ApiError::invalid(
            "name what the effects are on: `object` (+ `scene`), `source`, `track`, `bus`, `mix` or `master: true`",
        ))
    }

    /// The target, its name and its effects.
    fn target_effects(&self, p: &Value, cx: &Context<Self>) -> Result<(Target, String, Vec<Effect>), ApiError> {
        let target = self.effect_target(p, cx)?;
        let (name, effects) = target
            .find(self.studio.read(cx).workspace())
            .ok_or_else(|| ApiError::not_found(format!("the {} is gone", target.kind())))?;
        Ok((target, name, effects))
    }

    /// The installed plugins: the effects sheet's list, or (before it has been opened) Audio
    /// Units and the VST3s the last scan found, with a fresh VST3 scan started off the main
    /// thread. `false`: VST3s may be missing until that scan is done.
    fn known_plugins(&mut self, cx: &mut Context<Self>) -> (Arc<Vec<PluginInfo>>, bool) {
        if let Some(list) = &self.plugin_list {
            return (list.clone(), true);
        }
        let list = sorted(lightair_host::plugins::scan_audio_units().into_iter().chain(cached_vst3()).collect());
        self.plugin_list = Some(list.clone());
        cx.spawn(async move |this, cx| {
            let vst3 = cx.background_executor().spawn(async { crate::plugin_scan::vst3() }).await;
            let _ = this.update(cx, |this, _| {
                let others = this.plugin_list.iter().flat_map(|l| l.iter()).filter(|p| p.format != "vst3").cloned();
                this.plugin_list = Some(sorted(others.chain(vst3).collect()));
            });
        })
        .detach();
        (list, false)
    }

    fn effects_kinds(&mut self, p: &Value, cx: &mut Context<Self>) -> Reply {
        let only = text(p, "for");
        if let Some(f) = only
            && f != "video"
            && f != "audio"
        {
            return Err(ApiError::invalid("`for` is video or audio"));
        }
        let mut out = Map::new();
        if only != Some("audio") {
            out.insert("video".into(), catalog::CATALOG.iter().map(kind_json).collect());
        }
        if only != Some("video") {
            out.insert("audio".into(), catalog::AUDIO.iter().map(kind_json).collect());
            let (plugins, complete) = self.known_plugins(cx);
            out.insert("plugins".into(), plugins.iter().map(plugin_json).collect());
            if !complete {
                out.insert(
                    "note".into(),
                    "VST3 plugins are being scanned: this list has the last scan's; ask again in a moment for any new ones".into(),
                );
            }
            out.insert(
                "plugin_kind".into(),
                json!({"kind": catalog::PLUGIN_KIND, "settings": {"format": "au or vst3", "id": "a plugin's id from `plugins`"}}),
            );
        }
        Ok(Value::Object(out))
    }

    fn effects_list(&self, p: &Value, cx: &Context<Self>) -> Reply {
        let (target, name, effects) = self.target_effects(p, cx)?;
        let only = text(p, "only");
        let effects: Vec<Value> =
            effects.iter().filter(|e| only.is_none_or(|o| e.kind.starts_with(o))).map(effect_json).collect();
        Ok(json!({"target": {"kind": target.kind(), "id": target.id(), "name": name}, "effects": effects}))
    }

    /// A new effect of `kind` for a target, its settings `over` its defaults (a plugin's from
    /// the installed plugin its `settings.id` names).
    fn new_effect(
        &mut self,
        target: Target,
        kind: &str,
        over: Option<&Value>,
        cx: &mut Context<Self>,
    ) -> Result<Effect, ApiError> {
        let def = def_for(kind, target.audio())?;
        let mut effect = if def.kind == catalog::PLUGIN_KIND {
            let id = over.and_then(|s| text(s, "id")).ok_or_else(|| {
                ApiError::invalid("a plugin needs `settings.id`: one of the plugins effects.kinds lists")
            })?;
            let format = over.and_then(|s| text(s, "format"));
            let (plugins, _) = self.known_plugins(cx);
            let info = plugins
                .iter()
                .find(|p| p.id == id && format.is_none_or(|f| p.format == f))
                .ok_or_else(|| ApiError::not_found(format!("no installed plugin {id} (effects.kinds lists them)")))?;
            let mut e = catalog::plugin_effect(&info.format, &info.id, &info.name, &info.vendor);
            if !info.path.is_empty() {
                e.settings["path"] = Value::String(info.path.clone());
            }
            e
        } else {
            def.create()
        };
        if let Some(over) = over.filter(|o| o.is_object()) {
            effect.settings = merged(&effect.settings, &colours_of(def.kind, over));
        }
        Ok(effect)
    }

    fn effects_add(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let (target, name, effects) = self.target_effects(p, cx)?;
        let kind = need(p, "kind")?;
        // a face effect is one per source: one already there is changed instead
        if kind.starts_with("studio.") && effects.iter().any(|e| e.kind == kind) {
            return self.effects_set(call, cx);
        }
        let mut effect = self.new_effect(target, kind, p.get("settings"), cx)?;
        if let Some(n) = text(p, "name") {
            effect.name = n.to_string();
        }
        if let Some(on) = p.get("enabled").and_then(Value::as_bool) {
            effect.enabled = on;
        }
        let index = p.get("index").and_then(Value::as_u64).map(|i| i as usize);
        let id = effect.id;
        let label = format!("Add {} to {name}", effect.name);
        self.remote_exec(call.client, &label, vec![target.add(effect, index)], cx)?;
        Ok(json!({"effect": id}))
    }

    fn effects_update(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let (target, name, effects) = self.target_effects(p, cx)?;
        let old = effect_by(&effects, need(p, "effect")?)?;
        let mut new = old.clone();
        if let Some(over) = p.get("settings").filter(|s| s.is_object()) {
            new.settings = merged(&old.settings, &colours_of(&old.kind, over));
        }
        if let Some(on) = p.get("enabled").and_then(Value::as_bool) {
            new.enabled = on;
        }
        if let Some(n) = text(p, "name") {
            new.name = n.to_string();
        }
        let cmds = change(target, &effects, old, new);
        self.remote_exec(call.client, &format!("Change {} on {name}", old.name), cmds, cx)?;
        Ok(json!({}))
    }

    fn effects_remove(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let (target, name, effects) = self.target_effects(p, cx)?;
        let e = effect_by(&effects, need(p, "effect")?)?;
        self.remote_exec(call.client, &format!("Remove {} from {name}", e.name), vec![target.remove(e.id)], cx)?;
        Ok(json!({}))
    }

    /// The target's first effect of `kind`, turned on with these settings (added if it has none).
    fn effects_set(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let (target, name, effects) = self.target_effects(p, cx)?;
        let kind = need(p, "kind")?;
        let enabled = p.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let over = p.get("settings").filter(|s| s.is_object());
        if let Some(old) = effects.iter().find(|e| e.kind == kind) {
            let mut new = old.clone();
            if let Some(over) = over {
                new.settings = merged(&old.settings, &colours_of(&old.kind, over));
            }
            new.enabled = enabled;
            let cmds = change(target, &effects, old, new);
            self.remote_exec(call.client, &format!("Change {} on {name}", old.name), cmds, cx)?;
            return Ok(json!({"effect": old.id, "added": false}));
        }
        let mut effect = self.new_effect(target, kind, over, cx)?;
        effect.enabled = enabled;
        let id = effect.id;
        let label = format!("Add {} to {name}", effect.name);
        self.remote_exec(call.client, &label, vec![target.add(effect, None)], cx)?;
        Ok(json!({"effect": id, "added": true}))
    }

    fn transition_get(&self, cx: &Context<Self>) -> Value {
        let w = self.studio.read(cx).workspace();
        let mut default = transition_json(&w.transition);
        if let Some(s) = &w.stinger {
            default["stinger"] = stinger_json(s);
        }
        if let Some(t) = w.show.transition_scene {
            default["transition_scene"] = scene_ref(w, t);
        }
        let scenes: Vec<Value> = w
            .scenes
            .iter()
            .filter(|s| s.transition.is_some() || s.stinger.is_some() || s.transition_scene.is_some())
            .map(|s| {
                let mut v = json!({"scene": s.id, "name": s.name});
                if let Some(t) = &s.transition {
                    v["transition"] = transition_json(t);
                }
                if let Some(st) = &s.stinger {
                    v["stinger"] = stinger_json(st);
                }
                if let Some(t) = s.transition_scene {
                    v["transition_scene"] = scene_ref(w, t);
                }
                v
            })
            .collect();
        json!({"default": default, "scenes": scenes})
    }

    fn transition_set(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let w = self.studio.read(cx).workspace().clone();
        let kind = text(p, "kind").map(transition_kind).transpose()?;
        let dir = text(p, "direction").map(direction).transpose()?;
        let duration = p.get("duration_ms").and_then(Value::as_u64).map(|d| d.min(10_000) as u32);
        let stinger = stinger_param(p)?;
        let transition_scene = transition_scene_param(&w, p)?;
        let tweak = |base: TransitionSettings| TransitionSettings {
            kind: kind.unwrap_or(base.kind),
            duration_ms: duration.unwrap_or(base.duration_ms),
            direction: dir.unwrap_or(base.direction),
        };
        let changes = kind.is_some() || dir.is_some() || duration.is_some();
        let mut cmds = vec![];

        let label = match text(p, "scene") {
            None => {
                if p.get("clear").and_then(Value::as_bool) == Some(true) {
                    return Err(ApiError::invalid("`clear` is for a scene's own transition: name the `scene`"));
                }
                let t = tweak(w.transition);
                let has_stinger = stinger.clone().unwrap_or(w.stinger.clone()).is_some();
                let has_scene = transition_scene.unwrap_or(w.show.transition_scene).is_some();
                check_needs(t.kind, has_stinger, has_scene)?;
                if changes {
                    cmds.push(Command::SetTransition { settings: t });
                }
                if let Some(s) = stinger {
                    cmds.push(Command::SetStinger { stinger: s });
                }
                if let Some(ts) = transition_scene {
                    let mut show = w.show.clone();
                    show.transition_scene = ts;
                    cmds.push(Command::SetShow { show, label: "Change the transition scene".into() });
                }
                "Change the transition".to_string()
            }
            Some(key) => {
                let scene = scene_by(&w, key)?;
                if p.get("clear").and_then(Value::as_bool) == Some(true) {
                    cmds.push(Command::SetSceneTransition { scene: scene.id, transition: None });
                    cmds.push(Command::SetSceneStinger { scene: scene.id, stinger: None });
                    cmds.push(Command::SetSceneTransitionScene { scene: scene.id, transition_scene: None });
                } else {
                    let t = tweak(scene.transition.unwrap_or(w.transition));
                    // its own stinger or transition scene, else the workspace's
                    let has_stinger = stinger.clone().unwrap_or(scene.stinger.clone()).is_some() || w.stinger.is_some();
                    let has_scene = transition_scene.unwrap_or(scene.transition_scene).is_some()
                        || w.show.transition_scene.is_some();
                    if changes {
                        check_needs(t.kind, has_stinger, has_scene)?;
                        cmds.push(Command::SetSceneTransition { scene: scene.id, transition: Some(t) });
                    }
                    if let Some(s) = stinger {
                        cmds.push(Command::SetSceneStinger { scene: scene.id, stinger: s });
                    }
                    if let Some(ts) = transition_scene {
                        cmds.push(Command::SetSceneTransitionScene { scene: scene.id, transition_scene: ts });
                    }
                }
                format!("Change {}'s transition", scene.name)
            }
        };
        self.remote_exec(call.client, &label, cmds, cx)?;
        Ok(json!({}))
    }

    /// Each track's meters now (dBFS, silence as null), fader and mute.
    fn audio_levels(&self, cx: &Context<Self>) -> Value {
        let w = self.studio.read(cx).workspace();
        let tracks: Vec<Value> = w
            .tracks
            .iter()
            .map(|t| {
                let l = lightair_host::meters::meters().get(t.id).map(|c| c.levels());
                let (peak, rms) = l.map_or(([f32::NEG_INFINITY; 2], [f32::NEG_INFINITY; 2]), |l| (l.peak, l.magnitude));
                json!({
                    "track": t.id,
                    "name": t.name,
                    "peak_db": [db(peak[0]), db(peak[1])],
                    "rms_db": [db(rms[0]), db(rms[1])],
                    "clip": peak.iter().any(|p| *p >= 0.0),
                    "muted": t.muted,
                    "volume_db": db(t.volume_db),
                })
            })
            .collect();
        json!({"tracks": tracks})
    }

    fn audio_update(&mut self, call: &Call, cx: &mut Context<Self>) -> Reply {
        let p = &call.params;
        let w = self.studio.read(cx).workspace().clone();
        let old = track_by(&w, need(p, "track")?)?;
        let mut t = (**old).clone();
        if let Some(v) = num(p, "pan") {
            t.pan = v.clamp(-1.0, 1.0);
        }
        if let Some(v) = num(p, "trim_db") {
            t.trim_db = v.clamp(-24.0, 24.0);
        }
        if let Some(v) = p.get("mono").and_then(Value::as_bool) {
            t.mono = v;
        }
        if let Some(v) = p.get("invert").and_then(Value::as_bool) {
            t.invert = v;
        }
        if let Some(v) = p.get("sync_ms").and_then(Value::as_f64) {
            t.sync_ms = v.round().clamp(-2000.0, 2000.0) as i32;
        }
        let mut cmds = vec![];
        if t != **old {
            cmds.push(Command::UpdateTrack { track: t });
        }
        if let Some(cue) = p.get("cue").and_then(Value::as_bool)
            && cue != old.cue
        {
            cmds.push(Command::SetTrackCue { track: old.id, cue });
        }
        self.remote_exec(call.client, &format!("Change {}", old.name), cmds, cx)?;
        Ok(json!({}))
    }
}

/// The commands that turn `old` into `new` in a target's list: its settings and switch, or
/// (renamed) the effect taken out and put back in its place with the same id.
fn change(target: Target, effects: &[Effect], old: &Effect, new: Effect) -> Vec<Command> {
    if new.name != old.name {
        let at = effects.iter().position(|e| e.id == old.id);
        return vec![target.remove(old.id), target.add(new, at)];
    }
    let mut cmds = vec![];
    if new.settings != old.settings {
        cmds.push(target.settings(old.id, new.settings));
    }
    if new.enabled != old.enabled {
        cmds.push(target.enable(old.id, new.enabled));
    }
    cmds
}

/// A stinger transition needs a stinger video, and a Scene transition a scene to play.
fn check_needs(kind: TransitionKind, has_stinger: bool, has_scene: bool) -> Result<(), ApiError> {
    match kind {
        TransitionKind::Stinger if !has_stinger => {
            Err(ApiError::invalid("a stinger transition needs `stinger: {path, cut_ms}`"))
        }
        TransitionKind::Scene if !has_scene => {
            Err(ApiError::invalid("a Scene transition needs `transition_scene` (a scene to play)"))
        }
        _ => Ok(()),
    }
}
