//! The rest of the Editor over the Remote API, so agents reach what the panels do: looks
//! (filters, catalog effects, transitions, animations), compositing (blend, keys, masks), a
//! clip's sound (effects, voice clean-up) and the canvas's ducking, words (read, cut,
//! tighten), zooms, the canvas's settings and its in and out. All model-only: answered by
//! `Model::answer`, each change an undo step.

use lightair_model::catalog::{self, Control, EffectDef};
use lightair_render::edit::{Focus, Zoom};
use lightair_render::motion::{self, Motion};
use lightair_render::sequence::{
    Background, BlendMode, ClipEffect, Ducking, Filter, Keyer, Mask, MaskMode, MaskShape, SafeArea, Transition,
    TransitionKind, VoiceClean,
};

use super::*;
use crate::editor::screen_zooms;
use lightair_render::sequence::{Clip, Frame};

/// The methods answered here.
pub(super) const METHODS: [&str; 29] = [
    "editor.looks.catalog",
    "editor.looks.filter",
    "editor.looks.effect.add",
    "editor.looks.effect.set",
    "editor.looks.effect.remove",
    "editor.looks.transition",
    "editor.looks.animation",
    "editor.compose.set",
    "editor.compose.mask.add",
    "editor.compose.mask.set",
    "editor.compose.mask.remove",
    "editor.sound.effect.add",
    "editor.sound.effect.set",
    "editor.sound.effect.remove",
    "editor.sound.voice",
    "editor.sound.ducking",
    "editor.sound.duck_as_keys",
    "editor.words.get",
    "editor.words.cut",
    "editor.words.tighten",
    "editor.zooms.list",
    "editor.zooms.add",
    "editor.zooms.set",
    "editor.zooms.remove",
    "editor.zooms.show",
    "editor.canvas.set",
    "editor.range.set",
    "editor.range.clear",
    "editor.sound.list",
];

/// Of those, the ones that only read.
pub(super) const READS: [&str; 4] =
    ["editor.looks.catalog", "editor.words.get", "editor.zooms.list", "editor.sound.list"];

/// "Ease in", "ease-in", "ease_in" and "EASE IN" are one name.
fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.to_lowercase().replace(['-', '_'], " ");
    norm(a) == norm(b)
}

/// The value in `list` named `name`, or (when only one is) whose name starts with it ("social"
/// for "Social apps").
fn named<T: Copy>(list: &[(&str, T)], name: &str) -> Option<T> {
    let norm = |s: &str| s.to_lowercase().replace(['-', '_'], " ");
    if let Some((_, v)) = list.iter().find(|(n, _)| same_name(n, name)) {
        return Some(*v);
    }
    let starts: Vec<T> = list
        .iter()
        .filter(|(n, _)| !name.trim().is_empty() && norm(n).starts_with(&norm(name)))
        .map(|(_, v)| *v)
        .collect();
    (starts.len() == 1).then(|| starts[0])
}

fn names<T>(list: &[(&str, T)]) -> String {
    list.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

/// A colour as "#RRGGBB" (or "RRGGBB", or a number 0xRRGGBB).
fn colour_of(v: &Value) -> Option<u32> {
    match v {
        Value::String(s) => u32::from_str_radix(s.trim().trim_start_matches('#'), 16).ok().filter(|c| *c <= 0xFF_FFFF),
        Value::Number(n) => n.as_u64().filter(|c| *c <= 0xFF_FFFF).map(|c| c as u32),
        _ => None,
    }
}

/// `{"kind": "linear"|"radial", "angle": degrees, "stops": [[place 0..1, "#RRGGBB"], …]}` (2 to 4
/// stops) → the gradient.
fn gradient_of(v: &Value) -> Result<lightair_render::sequence::Gradient, Refusal> {
    use lightair_render::sequence::{Gradient, GradientKind};
    let bad = || Refusal::Invalid("`gradient` is {\"kind\": \"linear\" or \"radial\", \"angle\": degrees, \"stops\": [[0..1, \"#RRGGBB\"], …] (2 to 4)}".into());
    let kind = match v.get("kind").and_then(Value::as_str) {
        None | Some("linear") => GradientKind::Linear,
        Some("radial") => GradientKind::Radial,
        Some(_) => return Err(bad()),
    };
    let angle = v.get("angle").and_then(Value::as_f64).unwrap_or(180.0) as f32;
    let stops = v.get("stops").and_then(Value::as_array).ok_or_else(bad)?;
    if !(2..=Gradient::MAX_STOPS).contains(&stops.len()) {
        return Err(bad());
    }
    let stops = stops
        .iter()
        .map(|s| {
            let at = s.get(0).and_then(Value::as_f64).filter(|a| (0.0..=1.0).contains(a)).ok_or_else(bad)? as f32;
            let c = s.get(1).and_then(colour_of).ok_or_else(bad)?;
            Ok((at, c))
        })
        .collect::<Result<Vec<_>, Refusal>>()?;
    Ok(Gradient { kind, angle, stops }.tidy())
}

/// A canvas's background as the API shows it: none, a colour, blur, or a gradient (with its
/// preset's name when it is one).
fn background_json(b: Option<&Background>) -> Value {
    match b {
        None => Value::Null,
        Some(Background::Color { color }) => json!(hex(*color)),
        Some(Background::Blur { amount, dim }) => json!({"blur": amount, "dim": dim}),
        Some(b) => match b.gradient() {
            Some(g) => json!({
                "gradient": {
                    "kind": if g.kind == lightair_render::sequence::GradientKind::Radial { "radial" } else { "linear" },
                    "angle": g.angle,
                    "stops": g.stops.iter().map(|(p, c)| json!([p, hex(*c)])).collect::<Vec<_>>(),
                },
                "preset": b.preset_name(),
            }),
            None => Value::Null,
        },
    }
}

fn hex(c: u32) -> String {
    format!("#{c:06X}")
}

fn flag(p: &Value, k: &str) -> Option<bool> {
    p.get(k).and_then(Value::as_bool)
}

/// An effect's settings as given (keys its controls have), each made what the control stores
/// (a slider's number within its range, a switch's yes or no, a choice by its name, a colour
/// as "#RRGGBB"), over `base`.
fn effect_settings(
    def: &EffectDef,
    given: Option<&Value>,
    mut base: serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>, Refusal> {
    let Some(given) = given else { return Ok(base) };
    let given = given.as_object().ok_or_else(|| Refusal::Invalid("`settings` is an object: {key: value}".into()))?;
    let keys: Vec<&str> = def.controls.iter().filter_map(Control::key).collect();
    for (k, v) in given {
        let control = def.controls.iter().find(|c| c.key() == Some(k.as_str())).ok_or_else(|| {
            Refusal::Invalid(format!("{} has no setting {k} (it has: {})", def.name, keys.join(", ")))
        })?;
        let wrong = |what: &str| Refusal::Invalid(format!("{}'s {k} is {what}", def.name));
        let stored = match control {
            Control::Slider(s) => {
                let range = format!("a number from {} to {}", s.min, s.max);
                s.json(v.as_f64().filter(|x| (s.min..=s.max).contains(x)).ok_or_else(|| wrong(&range))?)
            }
            Control::Switch { .. } => json!(v.as_bool().ok_or_else(|| wrong("true or false"))?),
            Control::Choice { options, .. } => {
                let pick = options
                    .iter()
                    .find(|(n, pick)| v.as_str().is_some_and(|s| same_name(n, s)) || pick.json() == *v)
                    .map(|(_, pick)| pick.json());
                pick.ok_or_else(|| {
                    wrong(&format!("one of {}", options.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
                })?
            }
            Control::Colour { .. } => {
                let c = colour_of(v).ok_or_else(|| wrong("a colour, \"#RRGGBB\""))?;
                lightair_model::Colour::rgb(c).value()
            }
            _ => v.clone(),
        };
        base.insert(k.clone(), stored);
    }
    Ok(base)
}

fn effect_json(e: &ClipEffect) -> Value {
    let name = catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string());
    json!({"id": e.id, "kind": e.kind, "name": name, "on": e.on, "settings": e.settings})
}

fn def_json(d: &EffectDef) -> Value {
    let controls: Vec<Value> = d
        .controls
        .iter()
        .filter_map(|c| match c {
            Control::Slider(s) => Some(json!({"key": s.key, "name": s.label, "kind": "number", "min": s.min, "max": s.max, "default": s.default})),
            Control::Switch { key, label, default } => Some(json!({"key": key, "name": label, "kind": "switch", "default": default})),
            Control::Choice { key, label, options, .. } => {
                Some(json!({"key": key, "name": label, "kind": "choice", "options": options.iter().map(|(n, _)| *n).collect::<Vec<_>>()}))
            }
            Control::Colour { key, label, .. } => Some(json!({"key": key, "name": label, "kind": "colour"})),
            _ => None,
        })
        .collect();
    json!({"kind": d.kind, "name": d.name, "category": d.category.name(), "description": d.description, "settings": controls})
}

fn mask_json(n: usize, m: &Mask) -> Value {
    let shape = match &m.shape {
        MaskShape::Rectangle { radius } => json!({"shape": "rectangle", "radius": radius}),
        MaskShape::Ellipse => json!({"shape": "ellipse"}),
        MaskShape::Path { points } => json!({"shape": "path", "points": points}),
    };
    let mode = match m.mode {
        MaskMode::Add => "add",
        MaskMode::Subtract => "subtract",
        MaskMode::Intersect => "intersect",
    };
    let mut v = json!({"mask": n + 1, "id": m.id, "x": m.x, "y": m.y, "w": m.w, "h": m.h, "rotation": m.rotation, "feather": m.feather, "opacity": m.opacity, "invert": m.invert, "mode": mode});
    if let (Some(o), Some(s)) = (v.as_object_mut(), shape.as_object()) {
        o.extend(s.clone());
    }
    v
}

fn zoom_json(n: usize, z: &Zoom) -> Value {
    let focus = match z.focus {
        Focus::Pointer => json!("pointer"),
        Focus::Point { x, y } => json!({"x": x, "y": y}),
    };
    let mut out =
        json!({"zoom": n + 1, "start_ms": z.start_ms, "end_ms": z.end_ms, "scale": z.scale, "focus": focus, "auto": z.auto});
    if !z.stay.is_empty() {
        out["stay"] = json!({"cameras": z.stay, "to": z.stay_to});
    }
    out
}

/// A zoom on a take's screen: its times on the timeline, its clip, and whether it plays as it was
/// live.
fn screen_zoom_json(c: &Clip, n: usize, z: &Zoom) -> Value {
    let mut out = zoom_json(n, z);
    out["clip"] = json!(c.id);
    out["start_ms"] = json!(screen_zooms::timeline_at(c, z.start_ms));
    out["end_ms"] = json!(screen_zooms::timeline_at(c, z.end_ms));
    out["as_live"] = json!(z.as_live);
    out
}

/// The cameras a zoom of the canvas has staying put, as asked: `stay` (their media), `stay_to`.
fn stay_of(p: &Value, z: &mut Zoom) -> Result<(), Refusal> {
    if let Some(v) = p.get("stay") {
        z.stay = serde_json::from_value(v.clone())
            .map_err(|_| Refusal::Invalid("`stay` is a list of cameras (their media's ids)".into()))?;
    }
    match num(p, "stay_to") {
        Some(to) if !(0.3..=1.0).contains(&to) => return Err(Refusal::Invalid("`stay_to` is 0.3 to 1".into())),
        Some(to) => z.stay_to = to,
        None => {}
    }
    Ok(())
}

/// `scale` as asked (1 to 8 times).
fn scale_of(p: &Value) -> Result<Option<f32>, Refusal> {
    match num(p, "scale") {
        Some(s) if !(1.0..=8.0).contains(&s) => Err(Refusal::Invalid("`scale` is 1 to 8 (times)".into())),
        s => Ok(s),
    }
}

/// A zoom's focus as asked: `follow: true` (the pointer), or `x` and `y` (fractions).
fn focus_of(p: &Value, now: Option<Focus>) -> Result<Option<Focus>, Refusal> {
    if flag(p, "follow") == Some(true) {
        return Ok(Some(Focus::Pointer));
    }
    match (num(p, "x"), num(p, "y")) {
        (None, None) if flag(p, "follow") == Some(false) => Ok(Some(Focus::Point { x: 0.5, y: 0.5 })),
        (None, None) => Ok(None),
        (x, y) => {
            let (ox, oy) = match now {
                Some(Focus::Point { x, y }) => (x, y),
                _ => (0.5, 0.5),
            };
            let (x, y) = (x.unwrap_or(ox), y.unwrap_or(oy));
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                return Err(Refusal::Invalid("a zoom's `x` and `y` are fractions of the picture, 0 to 1".into()));
            }
            Ok(Some(Focus::Point { x, y }))
        }
    }
}

/// A clip's crop, flips, corners and border as a call asks (each checked).
#[derive(Default)]
pub(super) struct Extras {
    crop: Option<(f32, f32, f32, f32)>,
    radius: Option<f32>,
    border: Option<Option<(u32, f32)>>,
    flip_h: Option<bool>,
    flip_v: Option<bool>,
    /// `Some(None)`: the frame taken off; else what's asked of it.
    frame: Option<Option<FrameAsk>>,
}

/// A frame as a call asks for it: a kind, and any of its settings (each kept as the clip's
/// frame has it when not given).
#[derive(Default, Clone)]
pub(super) struct FrameAsk {
    kind: Option<lightair_render::sequence::FrameKind>,
    colour: Option<u32>,
    shadow: Option<lightair_render::sequence::FrameShadow>,
    dark: Option<bool>,
    address: Option<String>,
}

impl FrameAsk {
    /// `"Phone"` (a kind's name), or `{kind, colour, shadow, dark, address}`.
    fn of(v: &Value) -> Result<FrameAsk, Refusal> {
        use lightair_render::sequence::{FrameKind, FrameShadow};
        let kinds = || FrameKind::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ");
        let kind_of = |s: &str| {
            FrameKind::ALL
                .iter()
                .find(|(n, k)| same_name(n, s) || same_name(&format!("{k:?}"), s))
                .map(|(_, k)| *k)
                .ok_or_else(|| Refusal::Invalid(format!("no frame {s} ({})", kinds())))
        };
        if let Value::String(s) = v {
            return Ok(FrameAsk { kind: Some(kind_of(s)?), ..FrameAsk::default() });
        }
        if !v.is_object() {
            return Err(Refusal::Invalid("`frame` is a frame's name, {\"kind\", \"colour\", \"shadow\": off|soft|strong, \"dark\", \"address\"}, or null".into()));
        }
        let kind = v.get("kind").and_then(Value::as_str).map(kind_of).transpose()?;
        let colour = match v.get("colour").or_else(|| v.get("color")) {
            None => None,
            Some(Value::String(s)) if Frame::FINISHES.iter().any(|(n, _)| same_name(n, s)) => {
                Frame::FINISHES.iter().find(|(n, _)| same_name(n, s)).map(|(_, c)| *c)
            }
            Some(c) => Some(colour_of(c).ok_or_else(|| Refusal::Invalid("a frame's `colour` is \"#RRGGBB\" or a finish: black, silver, white, blue".into()))?),
        };
        let shadow = match v.get("shadow").and_then(Value::as_str) {
            None => None,
            Some(s) if same_name(s, "off") || same_name(s, "none") => Some(FrameShadow::Off),
            Some(s) if same_name(s, "soft") => Some(FrameShadow::Soft),
            Some(s) if same_name(s, "strong") => Some(FrameShadow::Strong),
            Some(_) => return Err(Refusal::Invalid("a frame's `shadow` is off, soft or strong".into())),
        };
        let dark = v.get("dark").and_then(Value::as_bool);
        let address = v.get("address").and_then(Value::as_str).map(|a| a.trim().chars().take(200).collect());
        Ok(FrameAsk { kind, colour, shadow, dark, address })
    }

    /// Onto the frame a clip has (or a new one: a phone, unless a kind was asked).
    fn onto(&self, had: Option<Frame>) -> Frame {
        let mut f = had.unwrap_or_else(|| Frame::new(self.kind.unwrap_or(lightair_render::sequence::FrameKind::Phone)));
        if let Some(k) = self.kind {
            f.kind = k;
        }
        if let Some(c) = self.colour {
            f.colour = c;
        }
        if let Some(s) = self.shadow {
            f.shadow = s;
        }
        if let Some(d) = self.dark {
            f.dark = d;
        }
        if let Some(a) = &self.address {
            f.address = a.clone();
        }
        f
    }
}

/// A clip's frame as the API shows it.
pub(super) fn frame_json(f: &Frame) -> Value {
    json!({
        "kind": f.kind.name(),
        "colour": hex(f.colour),
        "shadow": match f.shadow { lightair_render::sequence::FrameShadow::Off => "off", lightair_render::sequence::FrameShadow::Soft => "soft", lightair_render::sequence::FrameShadow::Strong => "strong" },
        "dark": f.dark,
        "address": f.address,
    })
}

impl Extras {
    /// What `p` asks of them; a wrong one refused (nothing is changed before).
    pub(super) fn of(p: &Value) -> Result<Extras, Refusal> {
        let crop = match p.get("crop") {
            None => None,
            Some(v) => {
                let a: Vec<f32> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect())
                    .unwrap_or_default();
                if a.len() != 4
                    || a.iter().any(|x| !(0.0..=0.9).contains(x))
                    || a[0] + a[2] >= 0.95
                    || a[1] + a[3] >= 0.95
                {
                    return Err(Refusal::Invalid(
                        "`crop` is [left, top, right, bottom], each a fraction 0 to 0.9 (leaving some picture)".into(),
                    ));
                }
                Some((a[0], a[1], a[2], a[3]))
            }
        };
        let radius = match num(p, "radius") {
            None => None,
            Some(r) if (0.0..=0.5).contains(&r) => Some(r),
            Some(_) => {
                return Err(Refusal::Invalid("`radius` is its corners' rounding, 0 to 0.5 of its short side".into()));
            }
        };
        let border = match p.get("border") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => {
                let color = v.get("color").or_else(|| v.get("colour")).and_then(colour_of).ok_or_else(|| {
                    Refusal::Invalid("`border` is {\"color\": \"#RRGGBB\", \"width\": pixels}, or null".into())
                })?;
                let width = v.get("width").and_then(Value::as_f64).unwrap_or(8.0) as f32;
                if !(0.5..=200.0).contains(&width) {
                    return Err(Refusal::Invalid("a border's `width` is 0.5 to 200 pixels".into()));
                }
                Some(Some((color, width)))
            }
        };
        let (fh, fv) = (flag(p, "flip_h"), flag(p, "flip_v"));
        let frame = match p.get("frame") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(Value::String(s)) if same_name(s, "none") => Some(None),
            Some(v) => Some(Some(FrameAsk::of(v)?)),
        };
        Ok(Extras { crop, radius, border, flip_h: fh, flip_v: fv, frame })
    }

    /// Whether it asks for any.
    pub(super) fn any(&self) -> bool {
        self.crop.is_some()
            || self.radius.is_some()
            || self.border.is_some()
            || self.flip_h.is_some()
            || self.flip_v.is_some()
            || self.frame.is_some()
    }

    pub(super) fn apply(&self, c: &mut Clip) {
        if let Some(v) = self.crop {
            c.crop = v;
        }
        if let Some(v) = self.radius {
            c.radius = v;
        }
        if let Some(v) = self.border {
            c.border = v;
        }
        if let Some(v) = self.flip_h {
            c.flip_h = v;
        }
        if let Some(v) = self.flip_v {
            c.flip_v = v;
        }
        if let Some(f) = &self.frame {
            c.frame = f.as_ref().map(|ask| ask.onto(c.frame.take()));
        }
    }
}

impl Model {
    /// The clips a call names: `clip`, or `clips`.
    fn clips_named(&self, p: &Value) -> Result<Vec<Id>, Refusal> {
        if let Some(list) = p.get("clips").and_then(Value::as_array) {
            return list.iter().map(|c| self.clip_named(c.as_str().unwrap_or_default())).collect();
        }
        Ok(vec![self.clip_named(need(p, "clip")?)?])
    }

    fn clip_now(&self, clip: Id) -> Result<Clip, Refusal> {
        self.seq().and_then(|s| s.clip(clip)).cloned().ok_or_else(|| Refusal::NotFound("that clip is gone".into()))
    }

    /// A clip's effect named by its id or its kind.
    fn effect_of<'a>(effects: &'a [ClipEffect], p: &Value) -> Result<&'a ClipEffect, Refusal> {
        let key = need(p, "effect")?;
        effects.iter().find(|e| e.id.to_string() == key).or_else(|| effects.iter().find(|e| e.kind == key)).ok_or_else(
            || {
                Refusal::NotFound(format!(
                    "the clip has no effect {key} (its effects: {})",
                    effects.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>().join(", ")
                ))
            },
        )
    }

    /// A picture: on a picture track, and not a title over nothing (anything drawn).
    pub(super) fn picture_clip(&self, clip: Id) -> Result<(), Refusal> {
        let s = self.seq().ok_or_else(no_project)?;
        let (t, _) = s.find(clip).ok_or_else(|| Refusal::NotFound("that clip is gone".into()))?;
        if s.tracks[t].kind != TrackKind::Video {
            return Err(Refusal::Invalid("that clip is sound: looks and compositing are for pictures".into()));
        }
        Ok(())
    }

    fn sound_clip(&self, clip: Id) -> Result<(), Refusal> {
        let c = self.clip_now(clip)?;
        let sounds = c.compound.is_some()
            || self.medium(c.media).is_some_and(|m| m.kind == MediaKind::Audio || !m.audio.is_empty());
        if sounds { Ok(()) } else { Err(Refusal::Invalid("that clip has no sound".into())) }
    }

    pub(super) fn answer_more(&mut self, method: &str, p: &Value) -> Answer {
        self.on_canvas(p)?;
        match method {
            // ---------------------------------------------------------------- looks
            "editor.looks.catalog" => Ok(json!({
                "filters": Filter::PRESETS.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                "filter_settings": ["brightness", "contrast", "saturation", "temperature", "vignette", "blur"],
                "effects": lightair_render::thumbs::effects().into_iter().map(def_json).collect::<Vec<_>>(),
                "sound_effects": lightair_render::sound::SOUND_EFFECTS.iter().filter_map(|k| catalog::def(k)).map(def_json).collect::<Vec<_>>(),
                "transitions": TransitionKind::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                "animations": {"in": motion::IN.iter().map(|(n, _)| *n).collect::<Vec<_>>(), "out": motion::IN.iter().map(|(n, _)| *n).collect::<Vec<_>>(), "combo": motion::COMBO.iter().map(|(n, _)| *n).collect::<Vec<_>>()},
                "blend_modes": BlendMode::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                "frames": lightair_render::sequence::FrameKind::ALL.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                "frame_finishes": Frame::FINISHES.iter().map(|(n, c)| json!({"name": n, "colour": hex(*c)})).collect::<Vec<_>>(),
                "backgrounds": Background::PRESETS.iter().map(|g| g.name).collect::<Vec<_>>(),
                "background_groups": Background::GROUPS.iter().map(|grp| json!({"group": grp, "presets": Background::PRESETS.iter().filter(|g| g.group == *grp).map(|g| g.name).collect::<Vec<_>>()})).collect::<Vec<_>>(),
                "export_presets": lightair_render::exporter::PRESETS.iter().map(|(n, ..)| *n).collect::<Vec<_>>(),
            })),
            "editor.looks.filter" => {
                let clips = self.clips_named(p)?;
                for c in &clips {
                    self.picture_clip(*c)?;
                }
                let preset = match text(p, "preset") {
                    None => None,
                    Some(n) => Some(
                        named(Filter::PRESETS, n)
                            .ok_or_else(|| Refusal::Invalid(format!("no filter {n} ({})", names(Filter::PRESETS))))?,
                    ),
                };
                let sliders = [
                    ("brightness", -1.0, 1.0),
                    ("contrast", 0.0, 2.0),
                    ("saturation", 0.0, 2.0),
                    ("temperature", -1.0, 1.0),
                    ("vignette", 0.0, 1.0),
                    ("blur", 0.0, 1.0),
                ];
                let mut values = Vec::new();
                for (k, lo, hi) in sliders {
                    if let Some(v) = p.get(k) {
                        let v = v
                            .as_f64()
                            .filter(|v| (lo..=hi).contains(&(*v as f32)))
                            .ok_or_else(|| Refusal::Invalid(format!("`{k}` is a number from {lo} to {hi}")))?;
                        values.push((k, v as f32));
                    }
                }
                if preset.is_none() && values.is_empty() {
                    return Err(Refusal::Invalid(format!(
                        "`preset` ({}) or a setting ({}) is needed",
                        names(Filter::PRESETS),
                        sliders.map(|s| s.0).join(", ")
                    )));
                }
                self.edit(|s| {
                    for id in &clips {
                        let Some(c) = s.clip_mut(*id) else { continue };
                        if let Some(f) = preset {
                            c.filter = f;
                        }
                        for (k, v) in &values {
                            let f = &mut c.filter;
                            match *k {
                                "brightness" => f.brightness = *v,
                                "contrast" => f.contrast = *v,
                                "saturation" => f.saturation = *v,
                                "temperature" => f.temperature = *v,
                                "vignette" => f.vignette = *v,
                                _ => f.blur = *v,
                            }
                        }
                    }
                });
                let c = self.clip_now(clips[0])?;
                Ok(json!({"filter": c.filter}))
            }
            "editor.looks.effect.add" | "editor.sound.effect.add" => {
                let sound = method.starts_with("editor.sound");
                let clip = self.clip_named(need(p, "clip")?)?;
                if sound {
                    self.sound_clip(clip)?
                } else {
                    self.picture_clip(clip)?
                }
                let kind = need(p, "kind")?;
                let allowed: Vec<&'static EffectDef> = if sound {
                    lightair_render::sound::SOUND_EFFECTS.iter().filter_map(|k| catalog::def(k)).collect()
                } else {
                    let media = self.clip_now(clip)?.media;
                    let faces = self.medium(media).is_some_and(lightair_render::face_blur::studyable);
                    let mut all = lightair_render::thumbs::effects();
                    all.extend(catalog::def(lightair_render::face_blur::KIND).filter(|_| faces));
                    all
                };
                let def =
                    allowed.iter().find(|d| d.kind == kind || same_name(d.name, kind)).copied().ok_or_else(|| {
                        Refusal::Invalid(format!(
                            "no {} {kind} (editor.looks.catalog lists them)",
                            if sound { "sound effect" } else { "effect" }
                        ))
                    })?;
                let settings = effect_settings(def, p.get("settings"), def.defaults())?;
                let mut e = ClipEffect::new(def.kind, settings);
                e.on = flag(p, "on").unwrap_or(true);
                let answer = effect_json(&e);
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        if sound { c.audio_effects.push(e) } else { c.effects.push(e) }
                    }
                });
                Ok(answer)
            }
            "editor.looks.effect.set" | "editor.sound.effect.set" => {
                let sound = method.starts_with("editor.sound");
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                let e = Self::effect_of(if sound { &c.audio_effects } else { &c.effects }, p)?.clone();
                let def =
                    catalog::def(&e.kind).ok_or_else(|| Refusal::State(format!("{} isn't in the catalog", e.kind)))?;
                if p.get("settings").is_none() && flag(p, "on").is_none() {
                    return Err(Refusal::Invalid("`settings` or `on` is needed".into()));
                }
                let settings = effect_settings(def, p.get("settings"), e.settings.clone())?;
                let on = flag(p, "on").unwrap_or(e.on);
                self.edit(|s| {
                    let Some(c) = s.clip_mut(clip) else { return };
                    let list = if sound { &mut c.audio_effects } else { &mut c.effects };
                    if let Some(x) = list.iter_mut().find(|x| x.id == e.id) {
                        x.settings = settings;
                        x.on = on;
                    }
                });
                let c = self.clip_now(clip)?;
                let list = if sound { &c.audio_effects } else { &c.effects };
                Ok(list.iter().find(|x| x.id == e.id).map(effect_json).unwrap_or_default())
            }
            "editor.looks.effect.remove" | "editor.sound.effect.remove" => {
                let sound = method.starts_with("editor.sound");
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                let id = Self::effect_of(if sound { &c.audio_effects } else { &c.effects }, p)?.id;
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        if sound {
                            c.audio_effects.retain(|e| e.id != id)
                        } else {
                            c.effects.retain(|e| e.id != id)
                        }
                        // its keys go with it
                        c.anim.retain(|k, _| !k.starts_with(&format!("fx.{id}.")));
                    }
                });
                let c = self.clip_now(clip)?;
                Ok(
                    json!({"effects": (if sound { &c.audio_effects } else { &c.effects }).iter().map(effect_json).collect::<Vec<_>>()}),
                )
            }
            "editor.looks.transition" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                self.picture_clip(clip)?;
                let kind = match need(p, "kind")? {
                    k if same_name(k, "none") => None,
                    k => Some(named(&TransitionKind::ALL, k).ok_or_else(|| {
                        Refusal::Invalid(format!("no transition {k} (none, {})", names(&TransitionKind::ALL)))
                    })?),
                };
                let dur = ms(p, "duration_ms").unwrap_or(500).max(100);
                let every = flag(p, "every").unwrap_or(false);
                let seq = self.seq().ok_or_else(no_project)?;
                if kind.is_some() && !every && seq.before(clip).is_none() {
                    return Err(Refusal::State(
                        "a transition plays across a cut: put this clip right after another on its track".into(),
                    ));
                }
                let cuts: Vec<Id> = if every {
                    seq.tracks
                        .iter()
                        .filter(|t| t.kind == TrackKind::Video && !t.captions)
                        .flat_map(|t| t.clips.iter().map(|c| c.id))
                        .filter(|c| seq.before(*c).is_some())
                        .collect()
                } else {
                    vec![clip]
                };
                self.edit(|s| {
                    for id in &cuts {
                        // no longer than either side of the cut
                        let longest =
                            s.before(*id).map_or(0, Clip::len_ms).min(s.clip(*id).map_or(0, Clip::len_ms)).max(100);
                        if let Some(c) = s.clip_mut(*id) {
                            c.transition = kind.map(|kind| Transition { kind, duration_ms: dur.min(longest), ..c.transition.unwrap_or_default() });
                        }
                    }
                });
                Ok(json!({"cuts": cuts.len()}))
            }
            "editor.looks.animation" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                self.picture_clip(clip)?;
                let slot = need(p, "slot")?;
                let list: &[(&str, motion::MotionKind)] = match slot {
                    "in" | "out" => &motion::IN,
                    "combo" => &motion::COMBO,
                    other => return Err(Refusal::Invalid(format!("no slot {other} (in, out, combo)"))),
                };
                let kind = need(p, "kind")?;
                let m = if same_name(kind, "none") {
                    None
                } else {
                    let k = named(list, kind).ok_or_else(|| {
                        Refusal::Invalid(format!("no {slot} animation {kind} (none, {})", names(list)))
                    })?;
                    let ms_ =
                        ms(p, "duration_ms").unwrap_or(if slot == "combo" { 2_000 } else { 500 }).clamp(100, 20_000);
                    Some(Motion { kind: k, ms: ms_ })
                };
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        match slot {
                            "in" => c.motion.enter = m,
                            "out" => c.motion.exit = m,
                            _ => c.motion.combo = m,
                        }
                    }
                });
                let c = self.clip_now(clip)?;
                Ok(json!({"motion": c.motion}))
            }
            // ---------------------------------------------------------------- compose
            "editor.compose.set" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                self.picture_clip(clip)?;
                let blend =
                    match text(p, "blend") {
                        None => None,
                        Some(b) => Some(named(&BlendMode::ALL, b).ok_or_else(|| {
                            Refusal::Invalid(format!("no blend mode {b} ({})", names(&BlendMode::ALL)))
                        })?),
                    };
                let now = self.clip_now(clip)?;
                // the key: its kind asked for (or the one it has), its settings over it
                let key = match (text(p, "key"), now.key) {
                    (Some(k), _) if same_name(k, "none") => Some(None),
                    (Some(k), cur) if same_name(k, "chroma") || same_name(k, "colour") || same_name(k, "color") => {
                        Some(Some(match cur {
                            Some(c @ Keyer::Chroma { .. }) => c,
                            _ => Keyer::green(),
                        }))
                    }
                    (Some(k), cur) if same_name(k, "luma") || same_name(k, "brightness") => Some(Some(match cur {
                        Some(c @ Keyer::Luma { .. }) => c,
                        _ => Keyer::luma(),
                    })),
                    (Some(k), _) => return Err(Refusal::Invalid(format!("no key {k} (none, chroma, luma)"))),
                    (None, cur) => cur.map(Some),
                };
                let unit = |k: &str| -> Result<Option<f32>, Refusal> {
                    match p.get(k) {
                        None => Ok(None),
                        Some(v) => v
                            .as_f64()
                            .filter(|v| (0.0..=1.0).contains(v))
                            .map(|v| Some(v as f32))
                            .ok_or_else(|| Refusal::Invalid(format!("`{k}` is a number from 0 to 1"))),
                    }
                };
                // a setting of the other kind of key: said, not ignored
                let chroma_only =
                    ["color", "colour", "similarity", "smoothness", "spill", "wrap", "clip_black", "clip_white"];
                let luma_only = ["low", "high", "softness"];
                let given = |ks: &[&str]| ks.iter().find(|k| p.get(**k).is_some()).map(|k| k.to_string());
                match key {
                    Some(Some(Keyer::Luma { .. })) => {
                        if let Some(k) = given(&chroma_only) {
                            return Err(Refusal::Invalid(format!(
                                "`{k}` is a chroma key's setting; this key is luma (low, high, softness)"
                            )));
                        }
                    }
                    Some(Some(Keyer::Chroma { .. })) => {
                        if let Some(k) = given(&luma_only) {
                            return Err(Refusal::Invalid(format!(
                                "`{k}` is a luma key's setting; this key is chroma (color, similarity, smoothness, spill, wrap, clip_black, clip_white)"
                            )));
                        }
                    }
                    _ => {}
                }
                let key = match key {
                    Some(Some(Keyer::Chroma {
                        color,
                        similarity,
                        smoothness,
                        spill,
                        wrap,
                        clip_black,
                        clip_white,
                        view,
                    })) => {
                        let color = match p.get("color").or_else(|| p.get("colour")) {
                            None => color,
                            Some(v) => colour_of(v).ok_or_else(|| Refusal::Invalid("`color` is \"#RRGGBB\"".into()))?,
                        };
                        Some(Some(Keyer::Chroma {
                            color,
                            similarity: unit("similarity")?.unwrap_or(similarity),
                            smoothness: unit("smoothness")?.unwrap_or(smoothness),
                            spill: unit("spill")?.unwrap_or(spill),
                            wrap: unit("wrap")?.unwrap_or(wrap),
                            clip_black: unit("clip_black")?.unwrap_or(clip_black),
                            clip_white: unit("clip_white")?.unwrap_or(clip_white),
                            view,
                        }))
                    }
                    Some(Some(Keyer::Luma { low, high, softness })) => Some(Some(Keyer::Luma {
                        low: unit("low")?.unwrap_or(low),
                        high: unit("high")?.unwrap_or(high),
                        softness: unit("softness")?.unwrap_or(softness),
                    })),
                    other => other,
                };
                if blend.is_none()
                    && text(p, "key").is_none()
                    && ![
                        "color",
                        "colour",
                        "similarity",
                        "smoothness",
                        "spill",
                        "wrap",
                        "clip_black",
                        "clip_white",
                        "low",
                        "high",
                        "softness",
                    ]
                    .iter()
                        .any(|k| p.get(*k).is_some())
                {
                    return Err(Refusal::Invalid("`blend`, `key` or a key's setting is needed".into()));
                }
                if now.key.is_none() && text(p, "key").is_none() && blend.is_none() {
                    return Err(Refusal::State("the clip has no key: set `key` (chroma, luma) first".into()));
                }
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        if let Some(b) = blend {
                            c.blend = b;
                        }
                        if let Some(k) = key {
                            c.key = k;
                        }
                    }
                });
                let c = self.clip_now(clip)?;
                let key = match c.key {
                    None => json!(null),
                    Some(Keyer::Chroma {
                        color, similarity, smoothness, spill, wrap, clip_black, clip_white, ..
                    }) => {
                        json!({"key": "chroma", "color": hex(color), "similarity": similarity, "smoothness": smoothness, "spill": spill, "wrap": wrap, "clip_black": clip_black, "clip_white": clip_white})
                    }
                    Some(Keyer::Luma { low, high, softness }) => {
                        json!({"key": "luma", "low": low, "high": high, "softness": softness})
                    }
                };
                Ok(json!({"blend": c.blend.name(), "key": key}))
            }
            "editor.compose.mask.add" | "editor.compose.mask.set" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                self.picture_clip(clip)?;
                let c = self.clip_now(clip)?;
                let adding = method.ends_with("add");
                let mut m = if adding {
                    let shape = match need(p, "shape")? {
                        s if same_name(s, "rectangle") => MaskShape::Rectangle { radius: 0.0 },
                        s if same_name(s, "ellipse") => MaskShape::Ellipse,
                        s if same_name(s, "path") => {
                            let pts: Vec<(f32, f32)> = p
                                .get("points")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|q| Some((q.get(0)?.as_f64()? as f32, q.get(1)?.as_f64()? as f32)))
                                        .collect()
                                })
                                .unwrap_or_default();
                            if pts.len() < 3 {
                                return Err(Refusal::Invalid(
                                    "a path needs `points`: three or more [x, y] (fractions of its box)".into(),
                                ));
                            }
                            MaskShape::Path { points: pts }
                        }
                        s => return Err(Refusal::Invalid(format!("no mask shape {s} (rectangle, ellipse, path)"))),
                    };
                    Mask::new(shape)
                } else {
                    let key = p
                        .get("mask")
                        .ok_or_else(|| Refusal::Invalid("`mask` (its number from 1, or its id) is needed".into()))?;
                    let found = match key {
                        Value::Number(n) => n.as_u64().and_then(|n| c.masks.get((n as usize).checked_sub(1)?)),
                        Value::String(s) => c.masks.iter().find(|m| m.id.to_string() == *s),
                        _ => None,
                    };
                    found.cloned().ok_or_else(|| {
                        Refusal::NotFound(format!("the clip has no mask {key} (it has {})", c.masks.len()))
                    })?
                };
                for (k, lo, hi) in [
                    ("x", -1.0, 2.0),
                    ("y", -1.0, 2.0),
                    ("w", 0.01, 4.0),
                    ("h", 0.01, 4.0),
                    ("feather", 0.0, 1.0),
                    ("opacity", 0.0, 1.0),
                    ("rotation", -3600.0, 3600.0),
                ] {
                    if let Some(v) = p.get(k) {
                        let v =
                            v.as_f64().map(|v| v as f32).filter(|v| (lo..=hi).contains(v)).ok_or_else(|| {
                                Refusal::Invalid(format!("a mask's `{k}` is a number from {lo} to {hi}"))
                            })?;
                        match k {
                            "x" => m.x = v,
                            "y" => m.y = v,
                            "w" => m.w = v,
                            "h" => m.h = v,
                            "feather" => m.feather = v,
                            "opacity" => m.opacity = v,
                            _ => m.rotation = v,
                        }
                    }
                }
                if let Some(r) = num(p, "radius") {
                    match &mut m.shape {
                        MaskShape::Rectangle { radius } => *radius = r.clamp(0.0, 0.5),
                        _ => return Err(Refusal::Invalid("`radius` is a rectangle's (its corners)".into())),
                    }
                }
                if let Some(i) = flag(p, "invert") {
                    m.invert = i;
                }
                if let Some(mode) = text(p, "mode") {
                    m.mode = match mode {
                        x if same_name(x, "add") => MaskMode::Add,
                        x if same_name(x, "subtract") => MaskMode::Subtract,
                        x if same_name(x, "intersect") => MaskMode::Intersect,
                        x => return Err(Refusal::Invalid(format!("no mask mode {x} (add, subtract, intersect)"))),
                    };
                }
                let id = m.id;
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        match c.masks.iter_mut().find(|x| x.id == id) {
                            Some(x) => *x = m,
                            None => c.masks.push(m),
                        }
                    }
                });
                let c = self.clip_now(clip)?;
                Ok(json!({"masks": c.masks.iter().enumerate().map(|(n, m)| mask_json(n, m)).collect::<Vec<_>>()}))
            }
            "editor.compose.mask.remove" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                let key = p
                    .get("mask")
                    .ok_or_else(|| Refusal::Invalid("`mask` (its number from 1, or its id) is needed".into()))?;
                let id = match key {
                    Value::Number(n) => {
                        n.as_u64().and_then(|n| c.masks.get((n as usize).checked_sub(1)?)).map(|m| m.id)
                    }
                    Value::String(s) => c.masks.iter().find(|m| m.id.to_string() == *s).map(|m| m.id),
                    _ => None,
                }
                .ok_or_else(|| Refusal::NotFound(format!("the clip has no mask {key} (it has {})", c.masks.len())))?;
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        c.masks.retain(|m| m.id != id);
                        c.anim.retain(|k, _| !k.starts_with(&format!("mask.{id}.")));
                    }
                });
                let c = self.clip_now(clip)?;
                Ok(json!({"masks": c.masks.iter().enumerate().map(|(n, m)| mask_json(n, m)).collect::<Vec<_>>()}))
            }
            // ---------------------------------------------------------------- sound
            "editor.sound.list" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                Ok(json!({
                    "effects": c.audio_effects.iter().map(effect_json).collect::<Vec<_>>(),
                    "voice": c.voice.map(|v| json!({"amount": v.amount, "podcast": v.podcast, "isolate": v.isolate})),
                    "duck": c.duck,
                    "volume": c.volume,
                    "muted": c.muted,
                }))
            }
            "editor.sound.voice" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                self.sound_clip(clip)?;
                let c = self.clip_now(clip)?;
                if c.compound.is_some() {
                    return Err(Refusal::Invalid(
                        "a voice is cleaned from its file: a compound clip has none of its own".into(),
                    ));
                }
                let voice = match p.get("amount") {
                    Some(Value::Null) => None,
                    Some(Value::String(s)) if same_name(s, "off") => None,
                    Some(v) => {
                        let a = v.as_f64().filter(|a| (0.0..=1.0).contains(a)).ok_or_else(|| {
                            Refusal::Invalid("`amount` is a number from 0 (light) to 1 (strong), or \"off\"".into())
                        })?;
                        Some(VoiceClean {
                            amount: a as f32,
                            podcast: flag(p, "podcast").unwrap_or(c.voice.is_some_and(|v| v.podcast)),
                            isolate: flag(p, "isolate").unwrap_or(c.voice.is_some_and(|v| v.isolate)),
                        })
                    }
                    None => match (c.voice, flag(p, "podcast"), flag(p, "isolate")) {
                        (_, None, None) => {
                            return Err(Refusal::Invalid("`amount`, `podcast` or `isolate` is needed".into()));
                        }
                        (Some(v), pod, iso) => {
                            Some(VoiceClean { podcast: pod.unwrap_or(v.podcast), isolate: iso.unwrap_or(v.isolate), ..v })
                        }
                        (None, _, _) => {
                            return Err(Refusal::State("the voice isn't cleaned: set `amount` too".into()));
                        }
                    },
                };
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        c.voice = voice;
                    }
                });
                Ok(json!({"voice": voice.map(|v| json!({"amount": v.amount, "podcast": v.podcast, "isolate": v.isolate}))}))
            }
            "editor.sound.ducking" => {
                let now = self.seq().map(|s| s.ducking).unwrap_or_default();
                let mut d = now;
                if let Some(on) = flag(p, "on") {
                    d.on = on;
                }
                for (k, lo, hi) in [
                    ("amount_db", 1.0, 40.0),
                    ("threshold_db", -80.0, -6.0),
                    ("attack_ms", 0.0, 2_000.0),
                    ("hold_ms", 0.0, 5_000.0),
                    ("release_ms", 0.0, 5_000.0),
                ] {
                    if let Some(v) = p.get(k) {
                        let v = v
                            .as_f64()
                            .map(|v| v as f32)
                            .filter(|v| (lo..=hi).contains(v))
                            .ok_or_else(|| Refusal::Invalid(format!("`{k}` is a number from {lo} to {hi}")))?;
                        match k {
                            "amount_db" => d.amount_db = v,
                            "threshold_db" => d.threshold_db = v,
                            "attack_ms" => d.attack_ms = v,
                            "hold_ms" => d.hold_ms = v,
                            _ => d.release_ms = v,
                        }
                    }
                }
                if flag(p, "reset") == Some(true) {
                    d = Ducking { on: d.on, ..Ducking::default() };
                }
                self.edit(|s| s.ducking = d);
                Ok(
                    json!({"ducking": {"on": d.on, "amount_db": d.amount_db, "threshold_db": d.threshold_db, "attack_ms": d.attack_ms, "hold_ms": d.hold_ms, "release_ms": d.release_ms}}),
                )
            }
            "editor.sound.duck_as_keys" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                if !self.clip_now(clip)?.duck {
                    return Err(Refusal::State(
                        "the clip isn't turned down under voices (editor.clip.set duck: true)".into(),
                    ));
                }
                let mut ok = false;
                self.edit(|s| ok = s.duck_as_keys(clip));
                if ok {
                    Ok(json!({"volume_keys": self.clip_now(clip)?.volume_keys.len()}))
                } else {
                    Err(Refusal::State("nothing ducks it: ducking is off, or no voice is heard over it".into()))
                }
            }
            // ---------------------------------------------------------------- words
            "editor.words.get" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                let m = self
                    .medium(c.media)
                    .ok_or_else(|| Refusal::Invalid("that clip has no file of its own to hear".into()))?;
                let Some(t) = &m.transcript else {
                    return Err(Refusal::State("not transcribed yet: editor.words.transcribe".into()));
                };
                let words: Vec<Value> = t
                    .words
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| w.end_ms > c.in_ms && w.start_ms < c.out_ms)
                    .map(|(i, w)| {
                        let at = c.start_ms + c.rel_of(w.start_ms.saturating_sub(c.in_ms) as f64).round() as u64;
                        json!({"word": i, "text": w.text.trim(), "start_ms": w.start_ms, "end_ms": w.end_ms, "at_ms": at, "filler": lightair_render::speech::filler(t, &w.text)})
                    })
                    .collect();
                Ok(json!({"language": t.language, "words": words}))
            }
            "editor.words.cut" | "editor.words.tighten" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self.clip_now(clip)?;
                let m =
                    self.medium(c.media).ok_or_else(|| Refusal::Invalid("that clip has no file of its own".into()))?;
                let t = m.transcript.clone();
                let ranges: Vec<(u64, u64)> = if method.ends_with("tighten") {
                    let t = t.ok_or_else(|| Refusal::State("not transcribed yet: editor.words.transcribe".into()))?;
                    let pause = ms(p, "pause_ms").unwrap_or(900).max(100);
                    let keep = ms(p, "keep_ms").unwrap_or(300).min(pause);
                    let (fillers, pauses) = (flag(p, "fillers").unwrap_or(true), flag(p, "pauses").unwrap_or(true));
                    let all = lightair_render::speech::tightening(
                        &t,
                        c.in_ms,
                        c.out_ms,
                        if pauses { pause } else { u64::MAX / 4 },
                        keep,
                    );
                    if fillers {
                        all
                    } else {
                        // only the pauses: what isn't a filler word
                        all.into_iter()
                            .filter(|(a, b)| {
                                !t.words.iter().any(|w| {
                                    w.start_ms.max(*a) < w.end_ms.min(*b)
                                        && lightair_render::speech::filler(&t, &w.text)
                                })
                            })
                            .collect()
                    }
                } else {
                    let mut r: Vec<(u64, u64)> = Vec::new();
                    if let Some(ws) = p.get("words").and_then(Value::as_array) {
                        let t = t
                            .as_ref()
                            .ok_or_else(|| Refusal::State("not transcribed yet: editor.words.transcribe".into()))?;
                        for w in ws {
                            let i = w.as_u64().ok_or_else(|| {
                                Refusal::Invalid("`words` are word numbers from editor.words.get".into())
                            })? as usize;
                            let w = t.words.get(i).ok_or_else(|| Refusal::NotFound(format!("no word {i}")))?;
                            r.push((w.start_ms, w.end_ms));
                        }
                    }
                    if let Some(rs) = p.get("ranges").and_then(Value::as_array) {
                        for x in rs {
                            let (a, b) = (x.get(0).and_then(Value::as_u64), x.get(1).and_then(Value::as_u64));
                            let Some((a, b)) = a.zip(b).filter(|(a, b)| b > a) else {
                                return Err(Refusal::Invalid(
                                    "`ranges` are [start_ms, end_ms] in the clip's file, each end after its start"
                                        .into(),
                                ));
                            };
                            r.push((a, b));
                        }
                    }
                    if r.is_empty() {
                        return Err(Refusal::Invalid("`words` (numbers from editor.words.get) or `ranges` ([start_ms, end_ms] in the file) is needed".into()));
                    }
                    r
                };
                let ranges: Vec<(u64, u64)> = lightair_render::speech::merge(ranges)
                    .into_iter()
                    .map(|(a, b)| (a.max(c.in_ms), b.min(c.out_ms)))
                    .filter(|(a, b)| b > a)
                    .collect();
                if ranges.is_empty() {
                    return Ok(json!({"removed_ms": 0}));
                }
                // its linked clips (its sound) cut at the same moments, unless `alone`
                let alone = flag(p, "alone").unwrap_or(false) || !self.linkage;
                let mut removed = 0;
                self.edit(|s| removed = Self::cut_with_links(s, clip, &ranges, alone));
                Ok(json!({"removed_ms": removed, "ranges": ranges}))
            }
            // ---------------------------------------------------------------- zooms
            "editor.zooms.list" => {
                let s = self.seq().ok_or_else(no_project)?;
                let zooms: Vec<Value> = s.zooms.iter().enumerate().map(|(n, z)| zoom_json(n, z)).collect();
                // those on takes' screens, which move only the picture in the screen's box
                let screens: Vec<Value> = s
                    .tracks
                    .iter()
                    .flat_map(|t| &t.clips)
                    .filter(|c| self.screen_clip(c.id).is_some())
                    .flat_map(|c| screen_zooms::shown_zooms(c).into_iter().map(|i| screen_zoom_json(c, i, &c.zooms[i])))
                    .collect();
                Ok(json!({"shown": !s.zooms_hidden, "zooms": zooms, "screens": screens}))
            }
            // with `clip`: a take's screen's own (its times the timeline's)
            m if m.starts_with("editor.zooms.") && p.get("clip").is_some() => self.screen_zoom_call(m, p),
            "editor.zooms.add" => {
                let s = self.seq().ok_or_else(no_project)?;
                let start = ms(p, "start_ms").unwrap_or(self.playhead);
                let end = ms(p, "end_ms").unwrap_or(start + 3_000).min(s.duration_ms());
                if end < start + 200 {
                    return Err(Refusal::Invalid("a zoom lasts 0.2 s at least, within the canvas".into()));
                }
                // over pictures (videos, stills, takes)
                let over = s
                    .tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Video && !t.captions)
                    .flat_map(|t| t.clips.iter())
                    .any(|c| {
                        c.start_ms < end
                            && start < c.end_ms()
                            && (c.is_scene() || self.medium(c.media).is_some_and(|m| m.kind != MediaKind::Audio))
                    });
                if !over {
                    return Err(Refusal::State("zooms go over videos, pictures and takes: there's none there".into()));
                }
                if s.zooms.iter().any(|z| z.start_ms < end && start < z.end_ms) {
                    return Err(Refusal::State(
                        "another zoom is there: editor.zooms.set it, or pick another time".into(),
                    ));
                }
                let scale = num(p, "scale").unwrap_or(lightair_render::zoom::DEFAULT_SCALE);
                if !(1.0..=8.0).contains(&scale) {
                    return Err(Refusal::Invalid("`scale` is 1 to 8 (times)".into()));
                }
                let focus = focus_of(p, None)?.unwrap_or(Focus::Point { x: 0.5, y: 0.5 });
                let mut z = Zoom::new(start, end, scale, focus);
                stay_of(p, &mut z)?;
                self.edit(|s| {
                    s.zooms.push(z.clone());
                    s.zooms.sort_by_key(|z| z.start_ms);
                });
                let s = self.seq().ok_or_else(no_project)?;
                let n = s.zooms.iter().position(|x| *x == z).unwrap_or(0);
                Ok(zoom_json(n, &z))
            }
            "editor.zooms.set" | "editor.zooms.remove" => {
                let s = self.seq().ok_or_else(no_project)?;
                let n =
                    p.get("zoom").and_then(Value::as_u64).ok_or_else(|| {
                        Refusal::Invalid("`zoom` (its number from 1, editor.zooms.list) is needed".into())
                    })? as usize;
                let i = n
                    .checked_sub(1)
                    .filter(|i| *i < s.zooms.len())
                    .ok_or_else(|| Refusal::NotFound(format!("no zoom {n} (there are {})", s.zooms.len())))?;
                if method.ends_with("remove") {
                    self.edit(|s| {
                        s.zooms.remove(i);
                    });
                    return Ok(json!({"zooms": self.seq().map_or(0, |s| s.zooms.len())}));
                }
                let mut z = s.zooms[i].clone();
                if let Some(a) = ms(p, "start_ms") {
                    z.start_ms = a;
                }
                if let Some(b) = ms(p, "end_ms") {
                    z.end_ms = b;
                }
                if z.end_ms < z.start_ms + 200 {
                    return Err(Refusal::Invalid("a zoom lasts 0.2 s at least".into()));
                }
                if s.zooms.iter().enumerate().any(|(j, o)| j != i && o.start_ms < z.end_ms && z.start_ms < o.end_ms) {
                    return Err(Refusal::State("it would run into another zoom".into()));
                }
                if let Some(sc) = num(p, "scale") {
                    if !(1.0..=8.0).contains(&sc) {
                        return Err(Refusal::Invalid("`scale` is 1 to 8 (times)".into()));
                    }
                    z.scale = sc;
                }
                if let Some(f) = focus_of(p, Some(z.focus))? {
                    z.focus = f;
                }
                stay_of(p, &mut z)?;
                z.auto = false;
                self.edit(|s| {
                    if let Some(x) = s.zooms.get_mut(i) {
                        *x = z.clone();
                    }
                    s.zooms.sort_by_key(|z| z.start_ms);
                });
                Ok(zoom_json(i, &z))
            }
            "editor.zooms.show" => {
                let on = flag(p, "on").ok_or_else(|| Refusal::Invalid("`on` (true or false) is needed".into()))?;
                self.edit(|s| s.zooms_hidden = !on);
                Ok(json!({"shown": on}))
            }
            // ---------------------------------------------------------------- the canvas
            "editor.canvas.set" => {
                let size = match p.get("size") {
                    None => None,
                    Some(_) => Some(size_of(p).ok_or_else(|| {
                        Refusal::Invalid(
                            "`size` is [width, height] (16 or more), or landscape, vertical, square, portrait".into(),
                        )
                    })?),
                };
                let fps = match num(p, "fps") {
                    None => None,
                    Some(f) if (1.0..=240.0).contains(&f) => Some(f as f64),
                    Some(_) => return Err(Refusal::Invalid("`fps` is 1 to 240".into())),
                };
                let background = match p.get("background") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(s)) if same_name(s, "none") => Some(None),
                    Some(Value::String(s)) if same_name(s, "blur") => {
                        Some(Some(Background::Blur { amount: 0.6, dim: 0.3 }))
                    }
                    Some(v @ Value::String(s)) => match colour_of(v) {
                        Some(c) if s.starts_with('#') => Some(Some(Background::Color { color: c })),
                        _ => match Background::PRESETS.iter().find(|g| same_name(g.name, s)) {
                            Some(g) => Some(Some(Background::Gradient { gradient: g.gradient() })),
                            None => {
                                return Err(Refusal::Invalid(format!(
                                    "`background` is none, \"#RRGGBB\", blur ({{\"blur\": amount, \"dim\": dim}}), a gradient ({{\"gradient\": {{\"kind\": \"linear\", \"angle\": 135, \"stops\": [[0, \"#112233\"], [1, \"#445566\"]]}}}}), or a preset: {}",
                                    Background::PRESETS.iter().map(|g| g.name).collect::<Vec<_>>().join(", ")
                                )));
                            }
                        },
                    },
                    Some(v) if v.get("gradient").is_some() => Some(Some(Background::Gradient { gradient: gradient_of(&v["gradient"])? })),
                    Some(v) if v.get("blur").is_some() => {
                        let amount = v.get("blur").and_then(Value::as_f64).unwrap_or(0.6).clamp(0.0, 1.0) as f32;
                        let dim = v.get("dim").and_then(Value::as_f64).unwrap_or(0.3).clamp(0.0, 1.0) as f32;
                        Some(Some(Background::Blur { amount, dim }))
                    }
                    Some(_) => {
                        return Err(Refusal::Invalid(
                            "`background` is none, \"#RRGGBB\", blur, a gradient or a preset's name".into(),
                        ));
                    }
                };
                let safe = match text(p, "safe_area") {
                    None => None,
                    Some(s) if same_name(s, "none") => Some(None),
                    Some(s) => Some(Some(named(&SafeArea::ALL, s).ok_or_else(|| {
                        Refusal::Invalid(format!("no safe area {s} (none, {})", names(&SafeArea::ALL)))
                    })?)),
                };
                let preset = match text(p, "export_preset") {
                    None => None,
                    Some(n) => Some(
                        lightair_render::exporter::PRESETS
                            .iter()
                            .find(|(x, ..)| same_name(x, n))
                            .map(|(_, _, st)| *st)
                            .ok_or_else(|| {
                                Refusal::Invalid(format!(
                                    "no export preset {n} ({})",
                                    lightair_render::exporter::PRESETS
                                        .iter()
                                        .map(|(x, ..)| *x)
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ))
                            })?,
                    ),
                };
                let proxies = flag(p, "proxies");
                let name = text(p, "name").map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                if size.is_none()
                    && fps.is_none()
                    && background.is_none()
                    && safe.is_none()
                    && preset.is_none()
                    && proxies.is_none()
                    && name.is_none()
                {
                    return Err(Refusal::Invalid(
                        "nothing to set: size, fps, background, safe_area, export_preset, proxies or name".into(),
                    ));
                }
                let canvas = self.canvas;
                self.edit_project(|pr| {
                    if let Some(v) = proxies {
                        pr.proxies = v;
                    }
                    let Some(c) = pr.canvas_mut(canvas) else { return };
                    if let Some(n) = name {
                        c.name = n;
                    }
                    let s = &mut c.sequence;
                    if let Some(v) = size {
                        s.size = v;
                    }
                    if let Some(v) = fps {
                        s.fps = v;
                    }
                    if let Some(v) = background {
                        s.background = v;
                    }
                    if let Some(v) = safe {
                        s.safe_area = v;
                    }
                    if let Some(v) = preset {
                        s.export = Some(v);
                    }
                });
                let s = self.seq().ok_or_else(no_project)?;
                Ok(json!({
                    "name": self.canvas_label(),
                    "size": [s.size.0, s.size.1],
                    "fps": s.fps,
                    "background": background_json(s.background.as_ref()),
                    "safe_area": s.safe_area.map(SafeArea::name),
                    "proxies": self.project.as_ref().map(|p| p.proxies),
                }))
            }
            "editor.range.set" => {
                let s = self.seq().ok_or_else(no_project)?;
                let (cur_in, cur_out) = s.range.unwrap_or((0, u64::MAX));
                let a = ms(p, "in_ms").unwrap_or(cur_in);
                let b = ms(p, "out_ms").unwrap_or(cur_out);
                if p.get("in_ms").is_none() && p.get("out_ms").is_none() {
                    return Err(Refusal::Invalid("`in_ms` or `out_ms` is needed".into()));
                }
                if b <= a {
                    return Err(Refusal::Invalid("the out mark comes after the in mark".into()));
                }
                let range = (a > 0 || b != u64::MAX).then_some((a, b));
                self.edit(|s| s.range = range);
                Ok(json!({"in_ms": a, "out_ms": (b != u64::MAX).then_some(b)}))
            }
            "editor.range.clear" => {
                self.edit(|s| s.range = None);
                Ok(json!({}))
            }
            // ---------------------------------------------------------------- clip extras
            _ => Err(Refusal::NotFound(format!("no method {method}"))),
        }
    }
}

impl Model {
    /// The zooms on a take's screen: `editor.zooms.add`, `.set` and `.remove` with its clip; `.set` with
    /// `to: "canvas"` moves them to the zoom track.
    fn screen_zoom_call(&mut self, method: &str, p: &Value) -> Result<Value, Refusal> {
        let id: Id = serde_json::from_value(p["clip"].clone())
            .map_err(|_| Refusal::Invalid("`clip` is a clip's id (editor.timeline.get)".into()))?;
        let (c, m) =
            self.screen_clip(id).ok_or_else(|| Refusal::State("that clip isn't a raw recording's screen".into()))?;
        let at = |t: u64| screen_zooms::medium_at(&c, t);
        let which = || {
            let n = p.get("zoom").and_then(Value::as_u64)?.checked_sub(1)? as usize;
            (n < c.zooms.len()).then_some(n)
        };
        let none = || Refusal::NotFound("`zoom` (its number, editor.zooms.list) isn't one of that clip's".into());
        match method {
            "editor.zooms.add" => {
                let start = ms(p, "start_ms").unwrap_or(self.playhead);
                let end = ms(p, "end_ms").unwrap_or(start + 2_000);
                if start < c.start_ms || start >= c.end_ms() {
                    return Err(Refusal::Invalid("it starts within the clip".into()));
                }
                let (a, b) = (at(start), at(end));
                if b < a + lightair_render::screen_zoom::SHORTEST_MS {
                    return Err(Refusal::Invalid("a zoom lasts 0.3 s at least, within the clip".into()));
                }
                if !Self::zoom_fits(&c, (a, b), None) {
                    return Err(Refusal::State("another zoom is there: editor.zooms.set it, or pick another time".into()));
                }
                let far = m.screen.as_ref().and_then(|s| s.look.as_ref()).map_or(2.0, |l| l.zoom_scale);
                let z = Zoom::new(a, b, scale_of(p)?.unwrap_or(far), focus_of(p, None)?.unwrap_or(Focus::Pointer));
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(id) {
                        c.zooms.push(z.clone());
                        c.zooms.sort_by_key(|z| z.start_ms);
                    }
                });
                let c = self.seq().and_then(|s| s.clip(id)).ok_or_else(no_project)?;
                let n = c.zooms.iter().position(|x| *x == z).unwrap_or(0);
                Ok(screen_zoom_json(c, n, &z))
            }
            "editor.zooms.set" if p.get("to").is_some() => {
                if p["to"] != "canvas" {
                    return Err(Refusal::Invalid("`to` is canvas".into()));
                }
                let only = match p.get("zoom") {
                    None => None,
                    Some(_) => Some(which().ok_or_else(none)?),
                };
                let mut moved = 0;
                self.edit(|s| moved = s.zooms_to_canvas(id, only));
                Ok(json!({"moved": moved, "zooms": self.seq().map_or(0, |s| s.zooms.len())}))
            }
            "editor.zooms.set" => {
                let i = which().ok_or_else(none)?;
                let was = &c.zooms[i];
                let a = ms(p, "start_ms").map_or(was.start_ms, at);
                let b = ms(p, "end_ms").map_or(was.end_ms, at);
                if b < a + lightair_render::screen_zoom::SHORTEST_MS {
                    return Err(Refusal::Invalid("a zoom lasts 0.3 s at least, within the clip".into()));
                }
                if !Self::zoom_fits(&c, (a, b), Some(i)) {
                    return Err(Refusal::State("it would run into another zoom".into()));
                }
                let (scale, focus) = (scale_of(p)?, focus_of(p, Some(was.focus))?);
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(id) {
                        screen_zooms::edit_zoom(c, i, |z| {
                            (z.start_ms, z.end_ms) = (a, b);
                            z.scale = scale.unwrap_or(z.scale);
                            z.focus = focus.unwrap_or(z.focus);
                        });
                        c.zooms.sort_by_key(|z| z.start_ms);
                    }
                });
                let c = self.seq().and_then(|s| s.clip(id)).ok_or_else(no_project)?;
                let n = c.zooms.iter().position(|z| (z.start_ms, z.end_ms) == (a, b)).unwrap_or(i);
                Ok(screen_zoom_json(c, n, &c.zooms[n]))
            }
            "editor.zooms.remove" => {
                let i = which().ok_or_else(none)?;
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(id) {
                        screen_zooms::remove_zoom(c, i);
                    }
                });
                Ok(json!({"zooms": self.seq().and_then(|s| s.clip(id)).map_or(0, |c| c.zooms.len())}))
            }
            _ => Err(Refusal::Invalid("`clip` goes with add, set and remove".into())),
        }
    }
}
