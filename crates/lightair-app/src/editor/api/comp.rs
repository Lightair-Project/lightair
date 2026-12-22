//! Compositions, blocks, variables and templates over the Remote API
//! (docs/plans/editor-compositions.md §3.8). What only reads or changes the project is answered
//! here, on the model; adding a composition, reading one again, checking it, snapshots and
//! templates need the window's side (`EditSession`, below).

use std::collections::BTreeMap;

use lightair_render::sequence::{Variable, VariableKind};

use super::*;
use crate::editor::compositions;

/// The methods the model answers here.
pub(super) const METHODS: [&str; 10] = [
    "editor.compositions.list",
    "editor.compositions.lint",
    "editor.compositions.set",
    "editor.blocks.list",
    "editor.variables.list",
    "editor.variables.declare",
    "editor.variables.set",
    "editor.variables.bind",
    "editor.variables.delete",
    "editor.templates.list",
];

/// Of those, the ones that only read.
pub(super) const READS: [&str; 5] = [
    "editor.compositions.list",
    "editor.compositions.lint",
    "editor.blocks.list",
    "editor.variables.list",
    "editor.templates.list",
];

/// The bind paths a clip property may take (contracts §1).
const BIND_PATHS: [&str; 11] =
    ["text", "text.color", "text.size", "shape.fill", "media", "x", "y", "scale", "rotation", "opacity", "values."];

fn kind_name(k: VariableKind) -> &'static str {
    match k {
        VariableKind::Text => "text",
        VariableKind::Number => "number",
        VariableKind::Colour => "colour",
        VariableKind::Media => "media",
        VariableKind::Toggle => "toggle",
        VariableKind::Choice => "choice",
    }
}

fn kind_of(s: &str) -> Option<VariableKind> {
    serde_json::from_value(json!(s.to_ascii_lowercase())).ok().or(match s.to_ascii_lowercase().as_str() {
        "string" | "font" => Some(VariableKind::Text),
        "enum" => Some(VariableKind::Choice),
        "audio" | "file" => Some(VariableKind::Media),
        _ => None,
    })
}

/// A composition medium's answer (`editor.compositions.list`).
pub(crate) fn composition_json(m: &lightair_render::sequence::Media) -> Value {
    let c = m.composition.clone().unwrap_or_default();
    let problems = compositions::lint(m);
    json!({
        "media": m.id,
        "name": m.name,
        "path": m.path,
        "index": m.path.join(&c.index),
        "size": [m.width, m.height],
        "fps": if c.fps.1 == 1 { json!(c.fps.0) } else { json!(format!("{}/{}", c.fps.0, c.fps.1)) },
        "duration_ms": m.duration_ms,
        "variables": c.variables.iter().map(|v| json!({"name": v.name, "label": v.label, "kind": kind_name(v.kind), "default": v.default, "choices": v.choices})).collect::<Vec<_>>(),
        "sound": c.audio.len(),
        "problems": problems.len(),
        "errors": problems.iter().filter(|p| p["severity"] == "error").count(),
        "baked": !c.bakes.is_empty(),
    })
}

impl Model {
    pub(super) fn answer_comp(&mut self, method: &str, p: &Value) -> Answer {
        match method {
            "editor.compositions.list" => {
                let pr = self.project.as_ref().ok_or_else(no_project)?;
                Ok(json!(
                    pr.media
                        .iter()
                        .filter(|m| m.kind == MediaKind::Composition)
                        .map(composition_json)
                        .collect::<Vec<_>>()
                ))
            }
            "editor.compositions.lint" => {
                if let Some(path) = text(p, "path") {
                    let path = std::path::PathBuf::from(path);
                    let index = if path.is_dir() { path.join("index.html") } else { path };
                    let problems = compositions::comp_lint_path(&index);
                    return Ok(json!({"problems": problems}));
                }
                let id = self.media_named(need(p, "media")?)?;
                let m = self.project.as_ref().and_then(|pr| pr.media(id)).ok_or_else(no_project)?;
                if m.kind != MediaKind::Composition {
                    return Err(Refusal::Invalid(format!("{} isn't a composition", m.name)));
                }
                Ok(json!({"problems": compositions::lint(m)}))
            }
            "editor.compositions.set" => {
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let values = p
                    .get("values")
                    .and_then(Value::as_object)
                    .ok_or_else(|| Refusal::Invalid("`values` is needed: {name: value}".into()))?
                    .clone();
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        for (k, v) in values {
                            if v.is_null() {
                                c.values.remove(&k);
                            } else {
                                c.values.insert(k, v);
                            }
                        }
                    }
                });
                Ok(json!({"values": self.seq().and_then(|s| s.clip(clip)).map(|c| c.values.clone())}))
            }
            "editor.blocks.list" => {
                let kind = text(p, "kind").map(str::to_ascii_lowercase);
                let q = text(p, "query").map(str::to_ascii_lowercase);
                Ok(json!(compositions::blocks()
                    .into_iter()
                    .filter(|b| kind.as_ref().is_none_or(|k| b.kind.to_ascii_lowercase().contains(k.as_str())))
                    .filter(|b| q.as_ref().is_none_or(|q| {
                        b.name.to_ascii_lowercase().contains(q.as_str())
                            || b.id.contains(q.as_str())
                            || b.tags.iter().any(|t| t.to_ascii_lowercase().contains(q.as_str()))
                    }))
                    .map(|b| json!({"id": b.id, "name": b.name, "kind": b.kind, "tags": b.tags, "duration_s": b.duration_s, "size": [b.size.0, b.size.1]}))
                    .collect::<Vec<_>>()))
            }
            "editor.variables.list" => Ok(self.api_variables()),
            "editor.variables.declare" => {
                let name = need(p, "name")?.trim().to_string();
                if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
                    return Err(Refusal::Invalid("a variable's `name` is letters, digits, _ or -".into()));
                }
                let kind = match text(p, "kind") {
                    Some(k) => kind_of(k).ok_or_else(|| {
                        Refusal::Invalid(format!("no variable kind {k}: text, number, colour, media, toggle or choice"))
                    })?,
                    None => VariableKind::Text,
                };
                let v = Variable {
                    name: name.clone(),
                    label: text(p, "label").unwrap_or_default().to_string(),
                    kind,
                    default: p.get("default").cloned().unwrap_or(Value::Null),
                    choices: p
                        .get("choices")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                        .unwrap_or_default(),
                };
                self.edit_project(|pr| match pr.variables.iter_mut().find(|x| x.name == name) {
                    Some(x) => *x = v,
                    None => pr.variables.push(v),
                });
                Ok(self.api_variables())
            }
            "editor.variables.set" => {
                let values = p
                    .get("values")
                    .and_then(Value::as_object)
                    .ok_or_else(|| Refusal::Invalid("`values` is needed: {name: value}".into()))?
                    .clone();
                let known: Vec<String> = self
                    .project
                    .as_ref()
                    .map(|pr| pr.variables.iter().map(|v| v.name.clone()).collect())
                    .unwrap_or_default();
                if let Some(unknown) = values.keys().find(|k| !known.contains(k)) {
                    return Err(Refusal::NotFound(format!(
                        "no variable {unknown} (editor.variables.declare makes one)"
                    )));
                }
                self.edit_project(|pr| {
                    for (k, v) in values {
                        if v.is_null() {
                            pr.values.remove(&k);
                        } else {
                            pr.values.insert(k, v);
                        }
                    }
                });
                Ok(self.api_variables())
            }
            "editor.variables.bind" => {
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let property = need(p, "property")?.to_string();
                if !BIND_PATHS.iter().any(|b| property == *b || (b.ends_with('.') && property.starts_with(b)))
                    && !property.starts_with("fx.")
                {
                    return Err(Refusal::Invalid(format!(
                        "no property {property}: text, text.color, text.size, shape.fill, media, x, y, scale, rotation, opacity, fx.<effect>.<setting> or values.<name>"
                    )));
                }
                let variable = p.get("variable").and_then(Value::as_str).map(str::to_string);
                if let Some(v) = &variable
                    && !self.project.as_ref().is_some_and(|pr| pr.variables.iter().any(|x| &x.name == v))
                {
                    return Err(Refusal::NotFound(format!("no variable {v} (editor.variables.declare makes one)")));
                }
                self.edit(|s| {
                    if let Some(c) = s.clip_mut(clip) {
                        match variable {
                            Some(v) => {
                                c.bind.insert(property, v);
                            }
                            None => {
                                c.bind.remove(&property);
                            }
                        }
                    }
                });
                Ok(json!({"bind": self.seq().and_then(|s| s.clip(clip)).map(|c| c.bind.clone())}))
            }
            "editor.variables.delete" => {
                let name = need(p, "name")?.to_string();
                if !self.project.as_ref().is_some_and(|pr| pr.variables.iter().any(|v| v.name == name)) {
                    return Err(Refusal::NotFound(format!("no variable {name}")));
                }
                self.edit_project(|pr| {
                    pr.variables.retain(|v| v.name != name);
                    pr.values.remove(&name);
                    for c in pr.canvases.iter_mut() {
                        for t in c.sequence.tracks.iter_mut() {
                            for clip in t.clips.iter_mut() {
                                clip.bind.retain(|_, v| *v != name);
                            }
                        }
                    }
                });
                Ok(self.api_variables())
            }
            "editor.templates.list" => {
                let ws = self.workspace.clone().ok_or_else(|| Refusal::State("no workspace is open".into()))?;
                Ok(json!(super::super::templates::list(&ws)))
            }
            _ => Err(Refusal::NotFound(format!("no method {method}"))),
        }
    }

    /// Every project variable, its value now and the clips that use it.
    pub(super) fn api_variables(&self) -> Value {
        let Some(pr) = self.project.as_ref() else { return json!([]) };
        let mut used: BTreeMap<&str, Vec<Id>> = BTreeMap::new();
        for c in &pr.canvases {
            for t in &c.sequence.tracks {
                for clip in &t.clips {
                    for v in clip.bind.values() {
                        used.entry(v.as_str()).or_default().push(clip.id);
                    }
                    if let Some(Content::Text(st)) = &clip.content {
                        for v in &pr.variables {
                            if st.text.contains(&format!("{{{{ {} ", v.name))
                                || st.text.contains(&format!("{{{{{}}}}}", v.name))
                                || st.text.contains(&format!("{{{{ {} }}}}", v.name))
                                || st.text.contains(&format!("{{{{{} ", v.name))
                                || st.text.contains(&format!("vars.{}", v.name))
                            {
                                used.entry(v.name.as_str()).or_default().push(clip.id);
                            }
                        }
                    }
                }
            }
        }
        json!(
            pr.variables
                .iter()
                .map(|v| json!({
                    "name": v.name,
                    "label": if v.label.is_empty() { &v.name } else { &v.label },
                    "kind": kind_name(v.kind),
                    "default": v.default,
                    "value": pr.values.get(&v.name).unwrap_or(&v.default),
                    "choices": v.choices,
                    "used_by": used.get(v.name.as_str()).cloned().unwrap_or_default(),
                }))
                .collect::<Vec<_>>()
        )
    }
}

// ------------------------------------------------------------ the window's side

/// Runs `work` on a thread of its own while this (the main) thread keeps Chromium going, so a
/// composition's frames can be made for it; its result, or `None` after `limit`.
fn pumping<T: Send + 'static>(limit: std::time::Duration, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    let start = std::time::Instant::now();
    loop {
        match rx.try_recv() {
            Ok(v) => return Some(v),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
        if start.elapsed() > limit {
            return None;
        }
        lightair_web::pump();
        std::thread::sleep(lightair_web::next_pump().min(std::time::Duration::from_millis(1)));
    }
}

/// BGRA pixels (as the renderer gives them) as a PNG.
fn png_of(bgra: &[u8], (w, h): (u32, u32)) -> Option<Vec<u8>> {
    let mut rgba = bgra.to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

impl EditSession {
    /// The methods answered on the window's side here; `None` for others.
    pub(super) fn answer_comp_session(&mut self, method: &str, p: &Value, cx: &mut Context<Self>) -> Option<Answer> {
        Some(match method {
            "editor.compositions.new" => self.api_composition_new(p, cx),
            "editor.compositions.reload" => self.api_composition_reload(p, cx),
            "editor.compositions.check" => self.api_composition_check(p),
            "editor.snapshot" => self.api_snapshot(p, cx),
            "editor.export.still" => self.api_still(p, cx),
            "editor.templates.save" => {
                let ws = match self.workspace.clone() {
                    Some(ws) => ws,
                    None => return Some(Err(Refusal::State("no workspace is open".into()))),
                };
                let Some(pr) = self.project.as_ref() else { return Some(Err(no_project())) };
                let name = text(p, "name").map(str::to_string).unwrap_or_else(|| pr.name.clone());
                super::super::templates::save(&ws, pr, &name)
                    .map(|id| json!({"id": id, "name": name}))
                    .map_err(|e| Refusal::State(e.to_string()))
            }
            "editor.templates.new" => {
                let ws = match self.workspace.clone() {
                    Some(ws) => ws,
                    None => return Some(Err(Refusal::State("no workspace is open".into()))),
                };
                let key = match need(p, "template") {
                    Ok(k) => k.to_string(),
                    Err(e) => return Some(Err(e)),
                };
                match super::super::templates::instantiate(&ws, &key, text(p, "name")) {
                    Ok(id) => {
                        self.open_project(id, cx);
                        Ok(json!({"id": id}))
                    }
                    Err(e) => Err(Refusal::NotFound(e)),
                }
            }
            _ => return None,
        })
    }

    fn workspace_dir(&self) -> Result<std::path::PathBuf, Refusal> {
        self.workspace.clone().ok_or_else(|| Refusal::State("no workspace is open".into()))
    }

    /// A composition into the project and onto the timeline: a block's copy, an existing folder
    /// or file, or an empty one to write into.
    fn api_composition_new(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        self.with_canvas(p, cx)?;
        let ws = self.workspace_dir()?;
        let size = self.seq().map_or((1920, 1080), |s| s.size);
        let fps = self.seq().map_or((30, 1), |s| {
            if s.fps.fract().abs() < 1e-6 { (s.fps as u32, 1) } else { ((s.fps * 1001.0).round() as u32, 1001) }
        });
        let folder = if let Some(path) = text(p, "path") {
            let path = std::path::PathBuf::from(path);
            if !compositions::is_composition(&path) {
                return Err(Refusal::NotFound(format!(
                    "{} isn't a composition (a folder with an index.html, or an .html file)",
                    path.display()
                )));
            }
            path
        } else if let Some(key) = text(p, "block") {
            let b = compositions::block(key)
                .ok_or_else(|| Refusal::NotFound(format!("no block {key} (editor.blocks.list)")))?;
            let name = text(p, "name").unwrap_or(&b.name).to_string();
            compositions::copy_into_workspace(&b.folder, &ws, &name).map_err(Refusal::State)?
        } else {
            let name = text(p, "name").unwrap_or("Composition").to_string();
            compositions::new_empty(&ws, &name, size, fps).map_err(Refusal::State)?
        };
        let mut m = compositions::media_of(&folder).map_err(Refusal::Invalid)?;
        if let Some(n) = text(p, "name") {
            m.name = n.to_string();
        }
        let id = m.id;
        let path = m.path.join(m.composition.as_ref().map_or("index.html", |c| c.index.as_str()));
        let put = Put::at(ms(p, "at_ms").or(Some(self.playhead)));
        self.take_media(vec![lightair_render::sequence::Part::of(m)], put, track_of(p), cx);
        let clip = self.seq().and_then(|s| {
            s.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| c.media == id && c.content.is_none()).map(|c| c.id)
        });
        super::super::compositions::watch(&folder);
        Ok(json!({"media": id, "clip": clip, "path": path, "folder": folder}))
    }

    /// A composition read again from its folder (after its files changed).
    fn api_composition_reload(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        let id = self.media_named(need(p, "media")?)?;
        self.reload_composition(id, cx).map_err(Refusal::Invalid)?;
        let m = self.project.as_ref().and_then(|pr| pr.media(id)).ok_or_else(no_project)?;
        Ok(composition_json(m))
    }

    /// Renders a composition's frames twice, in different orders, and compares them.
    fn api_composition_check(&mut self, p: &Value) -> Answer {
        let id = self.media_named(need(p, "media")?)?;
        let m = self.project.as_ref().and_then(|pr| pr.media(id)).cloned().ok_or_else(no_project)?;
        let source = compositions::source()
            .ok_or_else(|| Refusal::State("Chromium isn't bundled here: compositions can't be drawn".into()))?;
        let frames = p.get("frames").and_then(Value::as_u64).unwrap_or(12).clamp(2, 120) as usize;
        let values = self
            .project
            .as_ref()
            .map(|pr| {
                let project = lightair_render::variables::values_of(&pr.variables, &pr.values);
                lightair_render::variables::composition_values(&m, &Clip::new(m.id, 0, m.duration_ms), &project)
            })
            .unwrap_or_default();
        let len = m.duration_ms as f64 / 1000.0;
        let times: Vec<f64> = (0..frames).map(|i| len * i as f64 / frames as f64).collect();
        let result = pumping(std::time::Duration::from_secs(120), move || {
            let size = (m.width, m.height);
            let draw = |t: f64| {
                source
                    .frame(&lightair_render::FrameRequest {
                        media: &m,
                        values: &values,
                        time_s: t,
                        size,
                        preview: false,
                    })
                    .map(|px| {
                        let mut h: u64 = 0xcbf29ce484222325;
                        for &b in px.iter() {
                            h ^= b as u64;
                            h = h.wrapping_mul(0x100000001b3);
                        }
                        h
                    })
            };
            let first: Vec<Option<u64>> = times.iter().map(|&t| draw(t)).collect();
            let again: Vec<Option<u64>> =
                times.iter().rev().map(|&t| draw(t)).collect::<Vec<_>>().into_iter().rev().collect();
            (times, first, again)
        })
        .ok_or_else(|| Refusal::State("the composition took too long to draw (over 2 minutes)".into()))?;
        let (times, first, again) = result;
        if first.iter().any(Option::is_none) {
            return Err(Refusal::State("the composition couldn't be drawn (editor.compositions.lint says why)".into()));
        }
        let differing: Vec<f64> = times
            .iter()
            .zip(first.iter().zip(again.iter()))
            .filter(|(_, (a, b))| a != b)
            .map(|(t, _)| (t * 1000.0).round() / 1000.0)
            .collect();
        Ok(json!({"identical": differing.is_empty(), "frames": times.len(), "differing": differing}))
    }

    /// The canvas (or one clip) at a time, as a PNG.
    fn api_snapshot(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        self.with_canvas(p, cx)?;
        let mut owned = self.owned().ok_or_else(no_project)?;
        let at = ms(p, "at_ms").unwrap_or(self.playhead);
        if let Some(c) = text(p, "clip") {
            let clip = self.clip_named(c)?;
            for t in owned.seq.tracks.iter_mut() {
                t.clips.retain(|c| c.id == clip);
            }
        }
        let size = owned.seq.size;
        let width = p.get("width").and_then(Value::as_u64).unwrap_or(960).clamp(64, 3840) as u32;
        let height = ((width as f64 * size.1 as f64 / size.0.max(1) as f64).round() as u32).max(2);
        let source = compositions::source();
        let shot = pumping(std::time::Duration::from_secs(60), move || {
            let mut r =
                lightair_render::seqrender::SequenceRenderer::new_with(owned.view(), Some((width, height))).ok()?;
            r.set_frame_source(source);
            let px = r.frame(at);
            let out = r.out_size();
            png_of(&px, out).map(|png| (png, out))
        })
        .flatten()
        .ok_or_else(|| Refusal::State("the frame couldn't be drawn".into()))?;
        use base64::Engine as _;
        Ok(
            json!({"png": base64::engine::general_purpose::STANDARD.encode(&shot.0), "width": shot.1.0, "height": shot.1.1, "at_ms": at}),
        )
    }

    /// Clip › Export Still Frame…: the frame under the playhead, at the sequence's size, saved
    /// as a PNG (or JPEG, when the name ends .jpg) where the person picks.
    pub(in crate::editor) fn export_still_dialog(&mut self, cx: &mut Context<Self>) {
        if self.seq().is_none() {
            self.note = Some("Put something on the timeline first.".into());
            cx.notify();
            return;
        }
        let at = self.playhead;
        let name = self.project.as_ref().map_or("Still".to_string(), |pr| pr.name.clone());
        let dir = crate::prefs::load_from(&crate::prefs::path()).editor.export_folder.unwrap_or_else(dirs_exports);
        let file = format!("{name} {:02}m{:02}s{:03}.png", at / 60_000, at / 1000 % 60, at % 1000);
        let picked = cx.prompt_for_new_path(&dir, Some(&file));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut path))) = picked.await else { return };
            let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            let jpeg = ext == "jpg" || ext == "jpeg";
            if !jpeg && ext != "png" {
                path.set_extension("png");
            }
            let _ = this.update(cx, |this, cx| {
                let body = json!({"path": path.to_string_lossy(), "format": if jpeg { "jpeg" } else { "png" }});
                this.note = Some(match this.api_still(&body, cx) {
                    Ok(_) => format!("Still saved to {}", path.display()).into(),
                    Err(Refusal::Invalid(m) | Refusal::NotFound(m) | Refusal::State(m)) => {
                        format!("The still couldn't be saved: {m}").into()
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// A still of the canvas at full size, written as a file.
    fn api_still(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        self.with_canvas(p, cx)?;
        let owned = self.owned().ok_or_else(no_project)?;
        let at = ms(p, "at_ms").unwrap_or(self.playhead);
        let jpeg = text(p, "format").is_some_and(|f| f.eq_ignore_ascii_case("jpeg") || f.eq_ignore_ascii_case("jpg"));
        let name = self.project.as_ref().map_or("Still".to_string(), |pr| pr.name.clone());
        let path = match text(p, "path") {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let dir = self
                    .export_panel
                    .as_ref()
                    .map(|e| e.folder.clone())
                    .or_else(|| crate::prefs::load_from(&crate::prefs::path()).editor.export_folder)
                    .unwrap_or_else(dirs_exports);
                dir.join(format!(
                    "{name} {:02}m{:02}s{:03}.{}",
                    at / 60_000,
                    at / 1000 % 60,
                    at % 1000,
                    if jpeg { "jpg" } else { "png" }
                ))
            }
        };
        if lightair_render::face_blur::wanted(owned.view()).iter().any(|m| !lightair_render::face_blur::studied(m)) {
            return Err(Refusal::State("the faces to blur are still being found: try again in a moment".into()));
        }
        let size = owned.seq.size;
        let source = compositions::source();
        let pixels = pumping(std::time::Duration::from_secs(60), move || {
            let mut r = lightair_render::seqrender::SequenceRenderer::new_with(owned.view(), Some(size)).ok()?;
            r.set_frame_source(source);
            let px = r.frame(at);
            Some((px, r.out_size()))
        })
        .flatten()
        .ok_or_else(|| Refusal::State("the frame couldn't be drawn".into()))?;
        let mut rgba = pixels.0;
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let img = image::RgbaImage::from_raw(pixels.1.0, pixels.1.1, rgba)
            .ok_or_else(|| Refusal::State("the frame couldn't be drawn".into()))?;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let saved = if jpeg { image::DynamicImage::ImageRgba8(img).to_rgb8().save(&path) } else { img.save(&path) };
        saved.map_err(|e| Refusal::State(format!("couldn't write {}: {e}", path.display())))?;
        Ok(json!({"path": path}))
    }
}

/// Where stills go when no export folder was picked: the Movies (or Videos) folder.
fn dirs_exports() -> std::path::PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    if cfg!(windows) { home.join("Videos") } else { home.join("Movies") }
}
