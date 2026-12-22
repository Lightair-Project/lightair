//! The Editor over the Remote API and MCP (docs/plans/editor-parity.md, phase C): `editor.*`
//! methods that agents, PiAir, Stream Deck and scripts call to edit, answered here on the
//! session (shell/api_editor routes them and guards the ones that remove things).
//!
//! Projects, canvases and media are named by id or by name; clips by id (`editor.timeline.get`
//! lists them); times are in milliseconds on the canvas's timeline. Every change is an undo
//! step, as one made by hand.

use lightair_model::Id;
use lightair_render::exporter::PRESETS;
use lightair_render::loudness::LoudnessTarget;
use lightair_render::sequence::{Clip, Content, MediaKind, Project, Refit, TrackKind};
use lightair_store::recordings::Index;
use serde_json::{Value, json};

use super::model::Model;

mod comp;
mod more;
use super::{EditSession, MediaSource, Put, commands::Cmd, short};
use gpui_kit::*;

/// Why a call wasn't done: what kind of problem, and what to say.
pub enum Refusal {
    /// A parameter is missing or wrong.
    Invalid(String),
    /// What it names isn't there.
    NotFound(String),
    /// It can't be done now (no project open, an export running).
    State(String),
}

type Answer = Result<Value, Refusal>;

fn text<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn need<'a>(p: &'a Value, k: &str) -> Result<&'a str, Refusal> {
    text(p, k).ok_or_else(|| Refusal::Invalid(format!("`{k}` is needed")))
}

/// A layout stretch as the API shows it.
fn layout_json(index: usize, l: &lightair_render::edit::CamLayout) -> Value {
    json!({
        "index": index,
        "start_ms": l.start_ms,
        "end_ms": l.end_ms,
        "kind": l.kind,
        "yours": l.custom,
        "cameras": l.cams.iter().map(|c| ((b'A' + c) as char).to_string()).collect::<Vec<_>>(),
        "move_ms": l.move_ms,
        "ease": l.ease,
        "follow": l.follow.as_ref().map(|f| json!({"mics": f.mics, "cuts": f.cuts})),
    })
}

fn ms(p: &Value, k: &str) -> Option<u64> {
    p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v >= 0.0).map(|v| v as u64)
}

fn num(p: &Value, k: &str) -> Option<f32> {
    p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as f32)
}

fn id_of(s: &str) -> Option<Id> {
    serde_json::from_value(json!(s)).ok()
}

/// A clip as an answer names it.
fn clip_json(c: &Clip, name: String, track: usize) -> Value {
    json!({
        "id": c.id,
        "name": name,
        "track": track,
        "start_ms": c.start_ms,
        "end_ms": c.end_ms(),
        "in_ms": c.in_ms,
        "out_ms": c.out_ms,
        "speed": c.speed,
        "volume": c.volume,
        "muted": c.muted,
        "media": (c.content.is_none() && c.compound.is_none()).then_some(c.media),
        // a raw recording's scene (its objects are in it: editor.clip.compound opens it)
        "scene": c.is_scene(),
        "text": match &c.content { Some(Content::Text(t)) => Some(t.text.clone()), _ => None },
        "frame": c.frame.as_ref().map(more::frame_json),
    })
}

impl EditSession {
    /// Answers an `editor.*` method; `None` for any other.
    pub fn api(&mut self, method: &str, p: &Value, cx: &mut Context<Self>) -> Option<Answer> {
        if !method.starts_with("editor.") {
            return None;
        }
        // the workspace's projects, whether or not the Editor has shown yet
        self.show(cx);
        Some(self.answer(method, p, cx))
    }

    fn answer(&mut self, method: &str, p: &Value, cx: &mut Context<Self>) -> Answer {
        // a newer Lightair's project is read-only: what changes it is refused
        if let Some(no) = self.model.refuses(method) {
            return Err(no);
        }
        // what only reads or changes the project, the model answers; the window catches up
        if Model::handles(method) {
            self.with_canvas(p, cx)?;
            let (revision, playhead) = (self.revision, self.playhead);
            let answer =
                self.model.answer(method, p).unwrap_or_else(|| Err(Refusal::NotFound(format!("no method {method}"))));
            if self.revision != revision {
                self.refresh(cx);
            }
            if self.playhead != playhead {
                self.seek(self.playhead, cx);
            }
            cx.notify();
            return answer;
        }
        if let Some(answer) = self.answer_comp_session(method, p, cx) {
            cx.notify();
            return answer;
        }
        match method {
            "editor.projects.save_copy" => {
                let name = self.save_as_copy(cx).map_err(Refusal::State)?;
                Ok(json!({"id": self.project.as_ref().map(|p| p.id), "name": name}))
            }
            "editor.projects.new" => {
                let name = text(p, "name").unwrap_or("Untitled").to_string();
                match self.new_project(&name, cx) {
                    Some(id) => {
                        // a size or frame rate asked for: its first canvas (one step)
                        let (size, fps) = (size_of(p), num(p, "fps").filter(|f| (1.0..=240.0).contains(f)));
                        if size.is_some() || fps.is_some() {
                            self.change(
                                |s| {
                                    if let Some(size) = size {
                                        s.size = size;
                                    }
                                    if let Some(fps) = fps {
                                        s.fps = fps as f64;
                                    }
                                },
                                cx,
                            );
                        }
                        Ok(json!({"id": id}))
                    }
                    None => Err(Refusal::State("no workspace is open".into())),
                }
            }
            "editor.projects.open" => {
                let id = self.project_named(need(p, "project")?)?;
                self.open_project(id, cx);
                Ok(json!({"id": id}))
            }
            "editor.projects.rename" => {
                let name = need(p, "name")?.trim().to_string();
                if let Some(other) = text(p, "project") {
                    let id = self.project_named(other)?;
                    self.open_project(id, cx);
                }
                // (the project renamed, not the one open before, decides)
                if self.read_only() {
                    let name = self.project.as_ref().map_or(String::new(), |p| p.name.clone());
                    return Err(Refusal::State(format!("“{name}” was made by a newer Lightair and is read-only here")));
                }
                let (Some(ws), Some(pr)) = (self.workspace.clone(), self.project.as_mut()) else {
                    return Err(no_project());
                };
                pr.name = name;
                pr.save(&ws).map_err(|e| Refusal::State(e.to_string()))?;
                cx.notify();
                Ok(json!({}))
            }
            "editor.projects.delete" => {
                let id = self.project_named(need(p, "project")?)?;
                self.open_project(id, cx);
                self.delete_project(cx);
                Ok(json!({}))
            }
            "editor.canvases.add" => self.api_canvas_add(p, cx),
            "editor.canvases.select" => {
                let id = self.canvas_named(need(p, "canvas")?)?;
                self.show_canvas(id, cx);
                Ok(json!({"id": id}))
            }
            "editor.canvases.delete" => {
                let id = self.canvas_named(need(p, "canvas")?)?;
                if self.project.as_ref().is_some_and(|pr| pr.canvases.len() < 2) {
                    return Err(Refusal::State("a project keeps at least one canvas".into()));
                }
                if id == self.canvas {
                    let other =
                        self.project.as_ref().and_then(|pr| pr.canvases.iter().find(|c| c.id != id)).map(|c| c.id);
                    if let Some(o) = other {
                        self.show_canvas(o, cx);
                    }
                }
                self.change_project(
                    |pr| {
                        pr.delete_canvas(id);
                    },
                    cx,
                );
                Ok(json!({}))
            }
            "editor.media.add" => self.api_media_add(p, cx),
            "editor.clip.add" => {
                self.with_canvas(p, cx)?;
                let media = self.media_named(need(p, "media")?)?;
                let before = self.clip_ids();
                self.add(MediaSource::Media(media), ms(p, "at_ms"), track_of(p), cx);
                Ok(json!({"clips": self.clip_ids().into_iter().filter(|c| !before.contains(c)).collect::<Vec<_>>()}))
            }
            "editor.clip.compound" => {
                // picked clips (by id) into a compound clip; or one opened, closed, taken apart
                match text(p, "action").unwrap_or("make") {
                    "make" => {
                        self.with_canvas(p, cx)?;
                        let clips: Vec<Id> = p
                            .get("clips")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter().filter_map(Value::as_str).map(|c| self.clip_named(c)).collect::<Result<_, _>>()
                            })
                            .transpose()?
                            .unwrap_or_default();
                        if clips.is_empty() {
                            return Err(Refusal::Invalid("`clips` is needed".into()));
                        }
                        self.picked = clips;
                        self.make_compound(cx);
                        Ok(json!({"clip": self.picked.first()}))
                    }
                    "open" => {
                        let clip = self.clip_named(need(p, "clip")?)?;
                        self.open_compound(clip, cx);
                        Ok(json!({}))
                    }
                    "close" => {
                        self.close_compound(cx);
                        Ok(json!({}))
                    }
                    "break" => {
                        let clip = self.clip_named(need(p, "clip")?)?;
                        self.break_apart(clip, cx);
                        Ok(json!({"clips": self.picked}))
                    }
                    other => Err(Refusal::Invalid(format!("no action {other} (make, open, close, break)"))),
                }
            }
            "editor.seek" => {
                // the playhead to `at_ms` (on the canvas shown, or `canvas`)
                self.with_canvas(p, cx)?;
                let at = ms(p, "at_ms").ok_or_else(|| Refusal::Invalid("`at_ms` is needed".into()))?;
                let end = self.seq().map_or(0, |s| s.duration_ms());
                self.seek(at.min(end), cx);
                Ok(json!({"playhead_ms": self.playhead}))
            }
            "editor.levels" => {
                // the meters while playing: each track's peak and the master's (dBFS)
                let db = |v: f32| if v > 1e-6 { (20.0 * v.log10() * 10.0).round() / 10.0 } else { -120.0 };
                let tracks: Vec<Value> = self
                    .seq()
                    .map(|s| {
                        s.tracks
                            .iter()
                            .enumerate()
                            .filter_map(|(i, t)| {
                                self.levels
                                    .get(&t.id)
                                    .map(|(l, r)| json!({"track": i, "left_db": db(*l), "right_db": db(*r)}))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let (l, r) = self.master_level;
                Ok(
                    json!({"playing": self.playing.is_some(), "master": {"left_db": db(l), "right_db": db(r)}, "tracks": tracks}),
                )
            }
            "editor.words.transcribe" => {
                // a clip's speech heard on this computer, or by the service picked in the
                // Transcript panel (in the background; editor/connections)
                self.with_canvas(p, cx)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let c = self
                    .seq()
                    .and_then(|s| s.clip(clip))
                    .cloned()
                    .ok_or_else(|| Refusal::NotFound("that clip is gone".into()))?;
                let m = self
                    .medium(c.media)
                    .cloned()
                    .ok_or_else(|| Refusal::Invalid("that clip has no file of its own to hear".into()))?;
                if m.kind == MediaKind::Image {
                    return Err(Refusal::Invalid("a picture has no sound to hear".into()));
                }
                if self.transcribe_engine() == "local" && !super::looks::model().is_file() {
                    return Err(Refusal::State(
                        "the speech model isn't on this computer yet: get it from the Captions panel".into(),
                    ));
                }
                if let Some(busy) = self.transcribing {
                    return Err(Refusal::State(format!("already listening to {busy}: see editor.words.status")));
                }
                self.transcribe_medium(&m, cx);
                // (sending its sound to a service waits for the person's yes: editor/connections)
                match &self.conn.asking {
                    Some(ask) => {
                        Ok(json!({"started": false, "waiting_for": "consent", "service": ask.service(), "media": m.id}))
                    }
                    None => Ok(json!({"started": true, "media": m.id})),
                }
            }
            "editor.words.status" => {
                let words = self
                    .with_canvas(p, cx)
                    .ok()
                    .and_then(|_| text(p, "clip"))
                    .and_then(|c| self.clip_named(c).ok())
                    .and_then(|c| {
                        let c = self.seq()?.clip(c)?.clone();
                        Some(self.medium(c.media)?.transcript.as_ref()?.words.len())
                    });
                Ok(json!({"transcribing": self.transcribing, "words": words}))
            }
            "editor.multicams.list" => Ok(self.multicams_json()),
            // scenes found in a video clip (read in the background): `clip`, `sensitivity` (0 to 100,
            // default 55), `apply` ("markers" or "cuts": made when the reading ends)
            "editor.scenes.detect" => {
                self.with_canvas(p, cx)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let sens = ms(p, "sensitivity").unwrap_or(55).min(100) as u32;
                let apply = match text(p, "apply") {
                    None => None,
                    Some("markers") => Some(false),
                    Some("cuts") => Some(true),
                    Some(o) => return Err(Refusal::Invalid(format!("apply is markers or cuts, not {o}"))),
                };
                self.scenes_api(clip, sens, apply, cx).map_err(Refusal::State)?;
                Ok(json!({"started": true}))
            }
            "editor.scenes.status" => Ok(self.scenes_status()),
            // proxies on demand, Collect files, versions and the playback quality (editor/api_media)
            "editor.proxies.make"
            | "editor.proxies.status"
            | "editor.collect.start"
            | "editor.collect.status"
            | "editor.versions.list"
            | "editor.versions.save"
            | "editor.versions.restore"
            | "editor.playback.quality"
            | "editor.playback.status" => self.media_api(method, p, cx),
            "editor.multicam.make" => {
                // the clips' media lined up by their sound, into one multicam clip (in the background)
                self.with_canvas(p, cx)?;
                let ids: Vec<Id> = p
                    .get("clips")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Refusal::Invalid("`clips` (two or more) is needed".into()))?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|c| self.clip_named(c))
                    .collect::<Result<_, _>>()?;
                self.picked = ids.into_iter().collect();
                let timecode = match text(p, "sync") {
                    None | Some("sound") => false,
                    Some("timecode") => true,
                    Some(o) => return Err(Refusal::Invalid(format!("sync is sound or timecode, not {o}"))),
                };
                self.try_make_multicam(timecode, cx).map_err(Refusal::State)?;
                Ok(json!({"started": true}))
            }
            "editor.multicam.cut" => {
                // the multicam cut under the playhead (or `at_ms`) switched to an angle from there
                self.with_canvas(p, cx)?;
                if let Some(at) = ms(p, "at_ms") {
                    self.seek(at, cx);
                }
                let angle = self.angle_named(p.get("angle").unwrap_or(&Value::Null)).map_err(Refusal::Invalid)?;
                self.cut_to_angle(angle, cx);
                Ok(json!({}))
            }
            "editor.multicam.sound" => {
                self.with_canvas(p, cx)?;
                if let Some(at) = ms(p, "at_ms") {
                    self.seek(at, cx);
                }
                let angle = self.angle_named(p.get("angle").unwrap_or(&Value::Null)).map_err(Refusal::Invalid)?;
                self.sound_from(angle, cx).map_err(Refusal::State)?;
                Ok(self.multicams_json())
            }
            "editor.tracking.start" => {
                // a region of a video clip followed from the playhead (or `at_ms`) to its end
                self.with_canvas(p, cx)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let r: Vec<f32> = p
                    .get("region")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_f64().map(|v| v as f32)).collect())
                    .unwrap_or_default();
                if r.len() != 4 {
                    return Err(Refusal::Invalid(
                        "`region` is needed: [centre x, centre y, width, height] as fractions of the picture".into(),
                    ));
                }
                if let Some(at) = ms(p, "at_ms") {
                    self.seek(at, cx);
                }
                self.api_track(clip, (r[0], r[1], r[2], r[3]), text(p, "direction") == Some("back"), cx)
                    .map_err(Refusal::State)?;
                Ok(self.tracking_json())
            }
            "editor.tracking.status" => Ok(self.tracking_json()),
            "editor.stabilise.set" => {
                // a video clip's camera shake taken out: switched on (studied in the background)
                // or off, and its strength, smoothness and crop
                self.with_canvas(p, cx)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                self.api_stabilise(clip, p, cx).map_err(Refusal::State)?;
                Ok(self.stabilise_json(clip))
            }
            "editor.stabilise.status" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                Ok(self.stabilise_json(clip))
            }
            "editor.speedup.set" => {
                // a take's typing and idle stretches found and played faster (`typing`, `idle`: speeds;
                // `min_typing_ms`, `min_idle_ms`, `ease_ms`); done in the background, see the status
                self.with_canvas(p, cx)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                self.api_speedup(clip, p, cx).map_err(Refusal::State)?;
                Ok(self.speedup_json(clip))
            }
            "editor.speedup.status" => {
                let clip = self.clip_named(need(p, "clip")?)?;
                Ok(self.speedup_json(clip))
            }
            "editor.highlights.find" => {
                // the moments worth keeping in a stream recording (`path`, else the one shown),
                // with `keywords`, `sensitivity` and `kinds`; read in the background, see the status
                self.api_highlights_find(p, cx).map_err(Refusal::State)?;
                Ok(self.highlights_json())
            }
            "editor.highlights.status" => Ok(self.highlights_json()),
            "editor.highlights.make" => {
                // the moments checked (or `peaks`) as clips, or vertical shorts (`shorts`)
                self.api_highlights_make(p, cx).map_err(Refusal::State)?;
                Ok(self.highlights_json())
            }
            "editor.tracking.follow" => {
                let mask = p.get("mask").and_then(Value::as_u64).map(|n| n as usize);
                let follower = match text(p, "follower") {
                    Some(c) => Some(self.clip_named(c)?),
                    None => None,
                };
                self.api_follow(mask, follower, cx).map_err(Refusal::State)?;
                Ok(json!({}))
            }
            "editor.captions.add" => {
                // caption lines given (each [start_ms, end_ms, "words", [[word start, word end], …]?]), on the
                // captions track; `highlight` ({colour, box_colour, scale, lead_ms}) draws the spoken word
                self.with_canvas(p, cx)?;
                let lines: Vec<super::CaptionLine> = p
                    .get("lines")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Refusal::Invalid("`lines` is needed: [[start_ms, end_ms, \"words\"], …]".into()))?
                    .iter()
                    .filter_map(|l| {
                        let l = l.as_array()?;
                        let words = l
                            .get(3)
                            .and_then(Value::as_array)
                            .map(|w| {
                                w.iter().filter_map(|w| Some((w.get(0)?.as_u64()?, w.get(1)?.as_u64()?))).collect()
                            })
                            .unwrap_or_default();
                        Some((l.first()?.as_u64()?, l.get(1)?.as_u64()?, l.get(2)?.as_str()?.to_string(), words))
                    })
                    .filter(|(a, b, _, _)| b > a)
                    .collect();
                let n = lines.len();
                self.take_captions_timed(Ok(lines), cx);
                if let Some(h) = p.get("highlight") {
                    let h: lightair_render::highlight::WordHighlight =
                        serde_json::from_value(h.clone()).map_err(|e| Refusal::Invalid(format!("`highlight`: {e}")))?;
                    self.set_highlight(move |x| *x = h, cx);
                }
                Ok(json!({"captions": n}))
            }
            "editor.captions.import" => {
                // an SRT or WebVTT file's cues, as `editor.captions.add` makes them (no word timings)
                self.with_canvas(p, cx)?;
                let path = need(p, "path")?;
                let lines = super::looks::read_caption_file(std::path::Path::new(path)).map_err(Refusal::Invalid)?;
                let n = lines.len();
                self.take_captions_timed(Ok(lines), cx);
                Ok(json!({"captions": n, "path": path}))
            }
            "editor.captions.make" => {
                if !super::looks::model().is_file() {
                    return Err(Refusal::State(
                        "the speech model isn't on this computer yet: get it from the Captions panel".into(),
                    ));
                }
                self.with_canvas(p, cx)?;
                self.make_captions(cx);
                Ok(json!({"started": true}))
            }
            "editor.export.start" => self.api_export(p, cx),
            m if m.starts_with("editor.export.youtube.") => self.api_youtube(m, p, cx),
            "editor.export.status" => {
                // a batch's rows: each one's file, or why not (editor/batch)
                let mut status = self.api_export_status();
                status["files"] = self.batch_files_json();
                Ok(status)
            }
            "editor.export.cancel" => match self.export_panel.as_ref().and_then(|p| p.stop.clone()) {
                Some(stop) => {
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(json!({}))
                }
                None => Err(Refusal::State("no export is running".into())),
            },
            "editor.command" => {
                let name = need(p, "command")?;
                let cmd = Cmd::by_id(name)
                    .ok_or_else(|| Refusal::NotFound(format!("no command {name} (editor.commands lists them)")))?;
                self.run(cmd, cx);
                Ok(json!({}))
            }
            "editor.commands" => Ok(
                json!({"commands": super::commands::COMMANDS.iter().map(|(c, id, name, menu, _)| json!({"command": id, "name": name, "menu": menu.title(), "keys": c.keys()})).collect::<Vec<_>>()}),
            ),
            "editor.undo" | "editor.redo" => {
                self.undo(method == "editor.undo", cx);
                Ok(json!({}))
            }
            _ => Err(Refusal::NotFound(format!("no method {method}"))),
        }
    }

    // ------------------------------------------------------------ finding things

    /// The canvas a call names (`canvas`) shown first; else the one shown.
    fn with_canvas(&mut self, p: &Value, cx: &mut Context<Self>) -> Result<(), Refusal> {
        if self.project.is_none() {
            return Err(no_project());
        }
        if let Some(c) = text(p, "canvas") {
            let id = self.canvas_named(c)?;
            self.show_canvas(id, cx);
        }
        Ok(())
    }

    fn api_canvas_add(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        if self.project.is_none() {
            return Err(no_project());
        }
        let copy = match text(p, "copy_of") {
            Some(c) => Some(self.canvas_named(c)?),
            None => None,
        };
        // a copy without a size is a duplicate at its own size ("Landscape copy")
        let own = copy.and_then(|c| self.project.as_ref()?.canvas(c).map(|c| (c.sequence.size, c.name.clone())));
        let size = match (size_of(p), &own) {
            (Some(size), _) => size,
            (None, Some((size, _))) => *size,
            (None, None) => {
                return Err(Refusal::Invalid(
                    "`size` is needed: [width, height], or \"landscape\", \"vertical\", \"square\", \"portrait\""
                        .into(),
                ));
            }
        };
        let name = text(p, "name").map(str::to_string).or_else(|| {
            let (own_size, own_name) = own.as_ref()?;
            let project = self.project.as_ref()?;
            (*own_size == size).then(|| super::canvases::copy_name(project, own_name))
        });
        let fps = self.seq().map_or(30.0, |s| s.fps);
        let mut made = None;
        self.change_project(
            |pr| {
                made = match copy {
                    Some(from) => pr.copy_canvas(from, size, Refit::Fill, name.as_deref()),
                    None => Some(pr.add_canvas(name.as_deref(), size, fps)),
                }
            },
            cx,
        );
        let id = made.ok_or_else(|| Refusal::State("the canvas couldn't be made".into()))?;
        self.show_canvas(id, cx);
        Ok(json!({"id": id}))
    }

    /// A Library item (by id or title) or a file, into the project: on the timeline (at `at_ms`,
    /// or the main track's end) unless `keep` says only into the media.
    fn api_media_add(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        if self.project.is_none() {
            self.new_project("Untitled", cx);
        }
        self.with_canvas(p, cx)?;
        let keep = p.get("keep").and_then(Value::as_bool).unwrap_or(false);
        let put = if keep { Put::Keep } else { Put::at(ms(p, "at_ms")) };
        if let Some(file) = text(p, "file") {
            let path = std::path::PathBuf::from(file);
            if !path.is_file() {
                return Err(Refusal::NotFound(format!("no file {file}")));
            }
            let tx = self.tx.clone();
            let track = track_of(p);
            std::thread::spawn(move || {
                let media: Vec<_> = lightair_render::sequence::Media::from_file(&path)
                    .ok()
                    .map(lightair_render::sequence::Part::of)
                    .into_iter()
                    .collect();
                let _ = tx.send(super::Done::Media(media, put, track));
            });
            return Ok(json!({"adding": file}));
        }
        let key = need(p, "item")?;
        let ws = self.workspace.clone().ok_or_else(|| Refusal::State("no workspace is open".into()))?;
        let index = Index::load(&ws);
        let item = index
            .newest_first()
            .into_iter()
            .find(|i| i.id.to_string() == key || i.title.eq_ignore_ascii_case(key))
            .cloned()
            .ok_or_else(|| Refusal::NotFound(format!("no Library item {key}")))?;
        let title = item.title.clone();
        let tx = self.tx.clone();
        let track = track_of(p);
        std::thread::spawn(move || {
            let _ = tx.send(super::Done::Media(super::media_of(&item), put, track));
        });
        Ok(json!({"adding": title}))
    }

    /// Starts an export: a preset (by name), the canvas shown or every canvas (`all`), a
    /// loudness target ("off", "streaming", "podcast", or a number of LUFS), `chapters` (bool).
    fn api_export(&mut self, p: &Value, cx: &mut Context<Self>) -> Answer {
        if self.exporting.is_some() {
            return Err(Refusal::State("an export is running (editor.export.status)".into()));
        }
        self.with_canvas(p, cx)?;
        self.open_export(cx);
        let Some(panel) = self.export_panel.as_mut() else {
            return Err(Refusal::State("there's nothing on the timeline to export".into()));
        };
        if let Some(name) = text(p, "preset") {
            let (_, _, settings) = PRESETS
                .iter()
                .find(|(n, _, s)| n.eq_ignore_ascii_case(name) && super::export::offered_here(s))
                .ok_or_else(|| Refusal::NotFound(format!("no preset {name} on this computer")))?;
            panel.settings = *settings;
        }
        panel.all = p.get("all").and_then(Value::as_bool).unwrap_or(false);
        if let Some(l) = p.get("loudness") {
            panel.settings.loudness = match (l.as_str(), l.as_f64()) {
                (Some("streaming"), _) => LoudnessTarget::Streaming,
                (Some("podcast"), _) => LoudnessTarget::Podcast,
                (Some("off"), _) => LoudnessTarget::Off,
                (_, Some(v)) => LoudnessTarget::Lufs { lufs: v as f32 },
                _ => {
                    return Err(Refusal::Invalid(
                        "`loudness` is \"off\", \"streaming\", \"podcast\" or a number of LUFS".into(),
                    ));
                }
            };
        }
        if let Some(sub) = text(p, "subtitles") {
            use lightair_render::subtitles::{SubtitleFile, SubtitleOut};
            panel.settings.subtitles = match sub {
                "none" => SubtitleOut::default(),
                "embed" => SubtitleOut { embed: true, file: None },
                "srt" => SubtitleOut { embed: false, file: Some(SubtitleFile::Srt) },
                "vtt" => SubtitleOut { embed: false, file: Some(SubtitleFile::Vtt) },
                "embed+srt" => SubtitleOut { embed: true, file: Some(SubtitleFile::Srt) },
                _ => return Err(Refusal::Invalid("`subtitles` is none, embed, srt, vtt or embed+srt".into())),
            };
        }
        // the timeline's markers as chapters (on by default; MP4, MOV, MKV and WebM)
        if let Some(on) = p.get("chapters").and_then(Value::as_bool) {
            use lightair_render::exporter::ChapterMode;
            panel.settings.chapters = if on { ChapterMode::On } else { ChapterMode::Off };
        }
        if let Some(folder) = text(p, "folder") {
            panel.folder = std::path::PathBuf::from(folder);
        }
        // a dubbed canvas: the language it plays, a file each, or one file with a track each
        if let Some(l) = text(p, "languages") {
            self.set_export_languages(l).map_err(Refusal::Invalid)?;
        }
        // a batch: one export per row, with the panel's settings (editor/batch)
        if let Some(batch) = p.get("batch") {
            let rows = self.api_batch(batch, cx).map_err(Refusal::Invalid)?;
            self.comp.batch.tab = true;
            let mut status = self.api_export_status();
            status["batch"] = json!(rows);
            status["files"] = self.batch_files_json();
            return Ok(status);
        }
        self.run_export(cx);
        Ok(self.api_export_status())
    }
}

/// The methods the model answers itself (no window needed).
const MODEL_METHODS: [&str; 21] = [
    "editor.projects.list",
    "editor.canvases.list",
    "editor.timeline.get",
    "editor.media.list",
    "editor.media.set",
    "editor.clip.move",
    "editor.clip.trim",
    "editor.clip.split",
    "editor.clip.delete",
    "editor.clip.set",
    "editor.clip.key",
    "editor.text.add",
    "editor.markers.list",
    "editor.markers.add",
    "editor.markers.remove",
    "editor.adjustment.add",
    "editor.track.set",
    "editor.layouts.list",
    "editor.layouts.add",
    "editor.layouts.set",
    "editor.layouts.remove",
];

impl Model {
    /// Answers an `editor.*` method that only reads or changes the project (`None`: one the
    /// window's side answers). Each change is an undo step, saved.
    pub fn answer(&mut self, method: &str, p: &Value) -> Option<Answer> {
        Self::handles(method).then(|| match self.refuses(method) {
            Some(no) => Err(no),
            None if MODEL_METHODS.contains(&method) => self.answer_here(method, p),
            None if comp::METHODS.contains(&method) => self.answer_comp(method, p),
            None => self.answer_more(method, p),
        })
    }

    /// Whether `method` is one the model answers itself.
    pub fn handles(method: &str) -> bool {
        MODEL_METHODS.contains(&method) || more::METHODS.contains(&method) || comp::METHODS.contains(&method)
    }

    /// A method refused because the open project is read-only (a newer Lightair made it), when
    /// it would change the project.
    pub fn refuses(&self, method: &str) -> Option<Refusal> {
        const READING: [&str; 18] = [
            "editor.levels",
            "editor.projects.list",
            "editor.projects.new",
            "editor.projects.open",
            "editor.projects.delete",
            "editor.projects.save_copy",
            "editor.canvases.list",
            "editor.canvases.select",
            "editor.timeline.get",
            "editor.media.list",
            "editor.markers.list",
            "editor.multicams.list",
            "editor.scenes.status",
            "editor.tracking.status",
            "editor.export.start",
            "editor.export.status",
            "editor.export.cancel",
            "editor.seek",
        ];
        let reads = READING.contains(&method)
            || more::READS.contains(&method)
            || comp::READS.contains(&method)
            || ["editor.snapshot", "editor.compositions.check", "editor.export.still", "editor.templates.new"]
                .contains(&method)
            || ["editor.commands", "editor.projects.rename", "editor.words.status", "editor.export.youtube.get"]
                .contains(&method);
        (self.read_only() && !reads).then(|| {
            let name = self.project.as_ref().map_or(String::new(), |p| p.name.clone());
            Refusal::State(format!(
                "“{name}” was made by a newer Lightair and is read-only here: editor.projects.save_copy makes an editable copy"
            ))
        })
    }

    /// What the Remote API's `editor.changed` and `editor.export` events say (the MCP resources
    /// lightair://editor/timeline and /export are re-read on them): the open project, canvas and
    /// revision; the export's state, its progress to the whole per cent.
    pub fn told(&self) -> (Value, Value) {
        let changed = json!({
            "project": self.project.as_ref().map(|p| p.id),
            "canvas": self.project.as_ref().map(|_| self.canvas),
            "revision": self.revision,
            "read_only": self.read_only(),
        });
        let mut export = self.api_export_status();
        export["progress"] = json!(self.exporting.map(|p| (f64::from(p) * 100.0).round() / 100.0));
        (changed, export)
    }

    pub(super) fn api_export_status(&self) -> Value {
        let last = self.exports_done.last().map(|r| match r {
            Ok(path) => json!({"file": path}),
            Err(e) => json!({"error": e}),
        });
        json!({"running": self.exporting.is_some(), "progress": self.exporting, "last": last, "finished": self.exports_done.iter().filter_map(|r| r.as_ref().ok()).collect::<Vec<_>>()})
    }

    fn answer_here(&mut self, method: &str, p: &Value) -> Answer {
        match method {
            "editor.projects.list" => self.api_projects(),
            "editor.canvases.list" => self.api_canvases(),
            "editor.timeline.get" => {
                self.on_canvas(p)?;
                self.api_timeline()
            }
            "editor.media.list" => self.api_media(),
            "editor.media.set" => {
                let id = self.media_named(need(p, "media")?)?;
                let bin = p.get("bin").map(|b| b.as_str().map(str::to_string).filter(|b| !b.trim().is_empty()));
                let tags: Option<Vec<String>> = p
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
                let name = text(p, "name").map(str::to_string);
                // stars (0 clears) and the rejection, kept in the project
                let rating = p.get("rating").and_then(Value::as_u64).map(|r| r.min(5) as u8);
                let rejected = p.get("rejected").and_then(Value::as_bool);
                self.edit_project(|pr| {
                    if let Some(m) = pr.media.iter_mut().find(|m| m.id == id) {
                        if let Some(r) = rating {
                            m.set_rating(Some(r));
                        }
                        if let Some(r) = rejected {
                            m.set_rejected(r);
                        }
                        if let Some(b) = bin {
                            m.bin = b;
                        }
                        if let Some(t) = tags {
                            m.tags = t;
                        }
                        if let Some(n) = name {
                            m.name = n;
                        }
                    }
                });
                Ok(json!({}))
            }
            "editor.clip.move" => {
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let at = ms(p, "at_ms").ok_or_else(|| Refusal::Invalid("`at_ms` is needed".into()))?;
                let mut moved = false;
                let to = track_of(p);
                // (placed exactly where asked: the magnet is for the window's edits)
                let magnet = std::mem::replace(&mut self.magnet, false);
                self.edit(|s| {
                    let (cur, _) = s.find(clip).unwrap_or((0, 0));
                    moved = s.move_clip(clip, to.unwrap_or(cur), at);
                });
                self.magnet = magnet;
                if moved {
                    Ok(json!({}))
                } else {
                    Err(Refusal::State("it would overlap another clip there (or that track is another kind)".into()))
                }
            }
            "editor.clip.trim" => {
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let (start, end) = (ms(p, "start_ms"), ms(p, "end_ms"));
                if start.is_none() && end.is_none() {
                    return Err(Refusal::Invalid("`start_ms` or `end_ms` is needed".into()));
                }
                self.edit(|s| {
                    if let Some(t) = start {
                        s.trim_start(clip, t);
                    }
                    if let Some(t) = end {
                        s.trim_end(clip, t);
                    }
                });
                Ok(self.clip_answer(clip))
            }
            "editor.clip.split" => {
                self.on_canvas(p)?;
                let at = ms(p, "at_ms").unwrap_or(self.playhead);
                match text(p, "clip") {
                    // the clip, and its linked clips with it (as the Split command does) unless
                    // `alone`
                    Some(c) => {
                        let clip = self.clip_named(c)?;
                        let alone = p.get("alone").and_then(Value::as_bool).unwrap_or(false);
                        let crosses = |c: &Clip| c.start_ms < at && at < c.end_ms();
                        let mut group = vec![clip];
                        if !alone && let Some(seq) = self.seq() {
                            group.extend(
                                seq.linked(clip)
                                    .into_iter()
                                    .filter(|l| *l != clip && seq.clip(*l).is_some_and(crosses)),
                            );
                        }
                        let mut halves = Vec::new();
                        self.edit(|s| halves = super::tools::split_together(s, &group, at));
                        match halves.iter().find(|(c, _)| *c == clip) {
                            Some((_, r)) => Ok(
                                json!({"right": r, "split": halves.iter().map(|(c, r)| json!({"clip": c, "right": r})).collect::<Vec<_>>()}),
                            ),
                            None => Err(Refusal::State("the clip doesn't cross that moment".into())),
                        }
                    }
                    // everything under that moment, as the Split command does
                    None => {
                        self.playhead = at;
                        self.split_here();
                        Ok(json!({}))
                    }
                }
            }
            "editor.clip.delete" => {
                self.on_canvas(p)?;
                let clips: Vec<Id> = match p.get("clips").and_then(Value::as_array) {
                    Some(list) => {
                        list.iter().filter_map(Value::as_str).map(|c| self.clip_named(c)).collect::<Result<_, _>>()?
                    }
                    None => vec![self.clip_named(need(p, "clip")?)?],
                };
                self.edit(|s| {
                    for c in clips {
                        s.remove(c);
                    }
                    s.tidy();
                });
                Ok(json!({}))
            }
            "editor.clip.set" => {
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                // everything checked first (its extras, whether its speed fits), so a wrong value
                // changes nothing; then all of it in one undo step
                let extras = more::Extras::of(p)?;
                if extras.any() {
                    self.picture_clip(clip)?;
                }
                let group = self.keyed_clips(clip, "speed");
                let speed = num(p, "speed").map(|sp| sp.clamp(0.1, 16.0));
                if let Some(sp) = speed {
                    let mut probe = self.seq().cloned().ok_or_else(no_project)?;
                    if !super::kit::one_speed(&mut probe, &group, sp) {
                        return Err(Refusal::State("slower would run into the next clip: make room first".into()));
                    }
                }
                self.edit(|s| {
                    if let Some(sp) = speed {
                        super::kit::one_speed(s, &group, sp);
                    }
                    let Some(c) = s.clip_mut(clip) else { return };
                    extras.apply(c);
                    if let Some(v) = num(p, "volume") {
                        c.volume = v.clamp(0.0, 4.0);
                    }
                    if let Some(m) = p.get("muted").and_then(Value::as_bool) {
                        c.muted = m;
                    }
                    // turned down under voices (the canvas's ducking)
                    if let Some(d) = p.get("duck").and_then(Value::as_bool) {
                        c.duck = d;
                    }
                    let t = &mut c.transform;
                    if let Some(v) = num(p, "x") {
                        t.x = v;
                    }
                    if let Some(v) = num(p, "y") {
                        t.y = v;
                    }
                    if let Some(v) = num(p, "scale") {
                        t.scale = v.clamp(0.05, 10.0);
                    }
                    if let Some(v) = num(p, "rotation") {
                        t.rotation = v;
                    }
                    if let Some(v) = num(p, "opacity") {
                        t.opacity = v.clamp(0.0, 1.0);
                    }
                    if let Some(v) = ms(p, "fade_in_ms") {
                        c.fade_in_ms = v.min(c.len_ms() / 2);
                    }
                    if let Some(v) = ms(p, "fade_out_ms") {
                        c.fade_out_ms = v.min(c.len_ms() / 2);
                    }
                    if let (Some(words), Some(Content::Text(t))) = (text(p, "text"), c.content.as_mut()) {
                        t.text = words.to_string();
                    }
                    // its tilt in 3D: [around the horizontal axis, around the vertical], degrees
                    if let Some(t) = p.get("tilt").and_then(Value::as_array)
                        && let (Some(a), Some(b)) =
                            (t.first().and_then(Value::as_f64), t.get(1).and_then(Value::as_f64))
                    {
                        c.tilt = ((a as f32).clamp(-89.0, 89.0), (b as f32).clamp(-89.0, 89.0));
                    }
                    // its grade: wheels and curves (null: none)
                    match p.get("grade") {
                        Some(Value::Null) => c.grade = None,
                        Some(g) => {
                            if let Ok(g) = serde_json::from_value::<lightair_render::grade::Grade>(g.clone()) {
                                c.grade = (!g.is_none()).then_some(g);
                            }
                        }
                        None => {}
                    }
                    // sharpen and denoise: an object switches it on with its numbers, null off
                    for kind in ["sharpen", "denoise"] {
                        if let Some(v) = p.get(kind) {
                            super::grade::apply_detail_fx(c, kind, v);
                        }
                    }
                });
                Ok(self.clip_answer(clip))
            }
            "editor.clip.key" => {
                // a key for a property at a moment (its value there, how it moves on); `remove`
                // takes the key there away
                self.on_canvas(p)?;
                let clip = self.clip_named(need(p, "clip")?)?;
                let prop = need(p, "property")?.to_string();
                let at = ms(p, "at_ms").unwrap_or(self.playhead);
                let inside = self.seq().and_then(|s| s.clip(clip)).is_some_and(|c| c.start_ms <= at && at < c.end_ms());
                if !inside {
                    return Err(Refusal::Invalid("`at_ms` isn't over the clip".into()));
                }
                let value = num(p, "value");
                let remove = p.get("remove").and_then(Value::as_bool).unwrap_or(false);
                let ease = match text(p, "ease") {
                    None => None,
                    Some(e) => Some(
                        lightair_render::keys::Ease::ALL
                            .iter()
                            .find(|(n, _)| [" ", "_", "-"].iter().any(|sep| n.replace(' ', sep).eq_ignore_ascii_case(e)))
                            .map(|(_, e)| *e)
                            .or_else(|| {
                                let h: Vec<f32> = p.get("curve")?.as_array()?.iter().filter_map(|v| v.as_f64().map(|v| v as f32)).collect();
                                (e == "curve" && h.len() == 4).then(|| lightair_render::keys::Ease::Bezier { x1: h[0], y1: h[1], x2: h[2], y2: h[3] })
                            })
                            .ok_or_else(|| Refusal::Invalid(format!("no ease {e} (smooth, linear, hold, ease in, ease out, ease in and out, or curve with `curve`: [x1, y1, x2, y2])")))?,
                    ),
                };
                let targets = self.keyed_clips(clip, &prop);
                self.edit(|s| {
                    for id in &targets {
                        if let Some(c) = s.clip_mut(*id) {
                            key_one(c, &prop, at, remove, value, ease);
                        }
                    }
                });
                Ok(self.clip_answer(clip))
            }
            "editor.adjustment.add" => {
                // an adjustment layer over everything at `at_ms` for `duration_ms`
                self.on_canvas(p)?;
                let at = ms(p, "at_ms").unwrap_or(self.playhead);
                let len = ms(p, "duration_ms").unwrap_or(5_000).max(100);
                let mut placed = None;
                self.edit(|s| placed = Some(s.place_adjustment(at, len)));
                let id = placed.ok_or_else(|| Refusal::State("it couldn't be placed".into()))?;
                Ok(self.clip_answer(id))
            }
            "editor.track.set" => {
                // a video track's own filter and effects (on every clip of it)
                self.on_canvas(p)?;
                let n = p
                    .get("track")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| Refusal::Invalid("`track` (its index) is needed".into()))?
                    as usize;
                if self.seq().is_none_or(|s| n >= s.tracks.len()) {
                    return Err(Refusal::NotFound(format!("no track {n}")));
                }
                let filter = match text(p, "filter") {
                    None => None,
                    Some(name) => Some(
                        lightair_render::sequence::Filter::PRESETS
                            .iter()
                            .find(|f| f.0.eq_ignore_ascii_case(name))
                            .map(|f| f.1)
                            .ok_or_else(|| Refusal::Invalid(format!("no filter {name}")))?,
                    ),
                };
                let kinds = |k: &str| -> Result<Vec<&'static str>, Refusal> {
                    p.get(k)
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                        .unwrap_or_default()
                        .into_iter()
                        .map(|kind| {
                            lightair_model::catalog::def(kind)
                                .map(|d| d.kind)
                                .ok_or_else(|| Refusal::Invalid(format!("no effect {kind}")))
                        })
                        .collect()
                };
                let (add, remove) = (kinds("effects_add")?, kinds("effects_remove")?);
                // its sound: muted, solo, fader, and sound effects (each `{kind, …settings}`, the
                // catalog's defaults for the rest)
                let sound_add: Vec<lightair_render::sequence::ClipEffect> =
                    match p.get("audio_effects_add").and_then(Value::as_array) {
                        None => Vec::new(),
                        Some(a) => a
                            .iter()
                            .map(|e| {
                                let kind =
                                    e.get("kind").and_then(Value::as_str).or_else(|| e.as_str()).unwrap_or_default();
                                // a plugin (`{kind: "audio.plugin", format, id, name, vendor, path, state}`)
                                if kind == lightair_render::plugin_host::KIND {
                                    let settings: serde_json::Map<String, Value> = e
                                        .as_object()
                                        .into_iter()
                                        .flatten()
                                        .filter(|(k, _)| *k != "kind")
                                        .map(|(k, v)| (k.clone(), v.clone()))
                                        .collect();
                                    return Ok(lightair_render::sequence::ClipEffect::new(kind, settings));
                                }
                                let def = lightair_render::sound::SOUND_EFFECTS
                                    .contains(&kind)
                                    .then(|| lightair_model::catalog::def(kind))
                                    .flatten()
                                    .ok_or_else(|| Refusal::Invalid(format!("no sound effect {kind}")))?;
                                let mut settings = def.defaults();
                                if let Some(o) = e.as_object() {
                                    settings.extend(
                                        o.iter().filter(|(k, _)| *k != "kind").map(|(k, v)| (k.clone(), v.clone())),
                                    );
                                }
                                Ok(lightair_render::sequence::ClipEffect::new(def.kind, settings))
                            })
                            .collect::<Result<_, Refusal>>()?,
                    };
                let sound_remove = kinds("audio_effects_remove")?;
                // its colour (0xRRGGBB, "#RRGGBB" or a strip palette name; null: its kind's),
                // a video track's opacity (0–1) and blend mode, its name
                let colour: Option<Option<u32>> = match p.get("colour") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::Number(n)) => Some(Some(n.as_u64().unwrap_or(0) as u32 & 0xFFFFFF)),
                    Some(Value::String(c)) => Some(Some(
                        crate::mixer::STRIP_COLOURS
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(c))
                            .map(|(_, v)| *v)
                            .or_else(|| u32::from_str_radix(c.trim_start_matches('#'), 16).ok())
                            .ok_or_else(|| Refusal::Invalid(format!("no colour {c}")))?,
                    )),
                    Some(_) => {
                        return Err(Refusal::Invalid("`colour`: a number, \"#RRGGBB\" or a colour's name".into()));
                    }
                };
                let opacity = num(p, "opacity").map(|o| o.clamp(0.0, 1.0));
                let blend = match text(p, "blend") {
                    None => None,
                    Some(b) => Some(
                        lightair_render::sequence::BlendMode::ALL
                            .iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(b))
                            .map(|(_, m)| *m)
                            .ok_or_else(|| Refusal::Invalid(format!("no blend mode {b}")))?,
                    ),
                };
                let name = text(p, "name").map(|n| n.trim().to_string());
                let (muted, solo, gain) = (
                    p.get("muted").and_then(Value::as_bool),
                    p.get("solo").and_then(Value::as_bool),
                    num(p, "gain_db").map(|g| g.clamp(-60.0, 12.0)),
                );
                self.edit(|s| {
                    let Some(t) = s.tracks.get_mut(n) else { return };
                    if let Some(f) = filter {
                        t.filter = f;
                    }
                    if let Some(c) = colour {
                        t.colour = c;
                    }
                    if let Some(o) = opacity {
                        t.opacity = (o < 0.999).then_some(o);
                    }
                    if let Some(b) = blend {
                        t.blend = b;
                    }
                    if let Some(nm) = name {
                        t.name = (!nm.is_empty()).then_some(nm);
                    }
                    if let Some(m) = muted {
                        t.muted = m;
                    }
                    if let Some(v) = solo {
                        t.solo = v;
                    }
                    if let Some(g) = gain {
                        t.gain_db = g;
                    }
                    t.audio_effects.retain(|e| !sound_remove.contains(&e.kind.as_str()));
                    t.audio_effects.extend(sound_add);
                    t.effects.retain(|e| !remove.contains(&e.kind.as_str()));
                    for kind in &add {
                        if !t.effects.iter().any(|e| e.kind == *kind) {
                            let settings = lightair_model::catalog::def(kind).map(|d| d.defaults()).unwrap_or_default();
                            t.effects.push(lightair_render::sequence::ClipEffect::new(*kind, settings));
                        }
                    }
                });
                let t = self.seq().and_then(|s| s.tracks.get(n));
                Ok(json!({
                    "track": n,
                    "effects": t.map(|t| t.effects.iter().map(|e| e.kind.clone()).collect::<Vec<_>>()).unwrap_or_default(),
                    "filter": t.map(|t| t.filter),
                    "muted": t.map(|t| t.muted),
                    "solo": t.map(|t| t.solo),
                    "colour": t.and_then(|t| t.colour).map(|c| format!("#{c:06X}")),
                    "opacity": t.map(|t| t.opacity.unwrap_or(1.0)),
                    "blend": t.map(|t| t.blend.name()),
                    "gain_db": t.map(|t| t.gain_db),
                    "audio_effects": t.map(|t| t.audio_effects.iter().map(|e| json!({"kind": e.kind, "on": e.on, "settings": e.settings})).collect::<Vec<_>>()),
                }))
            }
            "editor.text.add" => {
                self.on_canvas(p)?;
                let words = need(p, "text")?.to_string();
                let size = self.seq().map_or((1920, 1080), |s| s.size);
                // any of the Text panel's styles, by name (the first, Title, when none or another)
                let st = text(p, "style").and_then(super::text_styles::named).unwrap_or(&super::text_styles::STYLES[0]);
                let (mut style, place) = st.make(size);
                style.text = words;
                let (at, len) =
                    (ms(p, "at_ms").unwrap_or(self.playhead), ms(p, "duration_ms").unwrap_or(3_000).max(100));
                let mut made = None;
                self.edit(|s| {
                    let id = s.place_content_on(Content::Text(style), at, len, track_of(p));
                    if let Some(c) = s.clip_mut(id) {
                        c.transform = place;
                    }
                    made = Some(id);
                });
                Ok(json!({"clip": made}))
            }
            "editor.markers.list" => {
                self.on_canvas(p)?;
                Ok(self.markers_answer())
            }
            "editor.layouts.list" => {
                self.on_canvas(p)?;
                let seq = self.seq().ok_or_else(|| Refusal::NotFound("no canvas".into()))?;
                Ok(json!({
                    "layouts": seq.layouts.iter().enumerate().map(|(i, l)| layout_json(i, l)).collect::<Vec<_>>(),
                    "yours": seq.custom_layouts.iter().map(|c| json!({"id": c.id, "name": c.name})).collect::<Vec<_>>(),
                    "kinds": lightair_render::edit::LayoutKind::ALL.iter().filter_map(|k| serde_json::to_value(k).ok()).collect::<Vec<_>>(),
                }))
            }
            "editor.layouts.add" | "editor.layouts.set" => {
                // a stretch of the layouts track: its times, its kind (or one of yours), which
                // camera each place shows (A is 0), how it glides in, and following the speaker
                self.on_canvas(p)?;
                let adding = method.ends_with("add");
                let seq = self.seq().ok_or_else(|| Refusal::NotFound("no canvas".into()))?;
                let index = if adding {
                    None
                } else {
                    let i = p
                        .get("index")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| Refusal::Invalid("`index` (the stretch's) is needed".into()))?
                        as usize;
                    if i >= seq.layouts.len() {
                        return Err(Refusal::NotFound(format!("no layout stretch {i}")));
                    }
                    Some(i)
                };
                let kind = match text(p, "kind") {
                    None => None,
                    Some(k) => Some(
                        serde_json::from_value::<lightair_render::edit::LayoutKind>(json!(
                            k.to_lowercase().replace([' ', '-'], "_")
                        ))
                        .map_err(|_| {
                            Refusal::Invalid(format!("no layout kind {k} (editor.layouts.list says which)"))
                        })?,
                    ),
                };
                let custom = match text(p, "yours") {
                    None => None,
                    Some(y) => Some(
                        seq.custom_layouts
                            .iter()
                            .find(|c| c.id.to_string() == y || c.name.eq_ignore_ascii_case(y))
                            .map(|c| c.id)
                            .ok_or_else(|| Refusal::NotFound(format!("no layout of yours named {y}")))?,
                    ),
                };
                // each place's camera: a letter ("A", "b"), or its number from 0 (as a number or
                // in a string); anything else is refused rather than read as camera A
                let cams: Option<Vec<u8>> = match p.get("cameras").and_then(Value::as_array) {
                    None => None,
                    Some(a) => Some(
                        a.iter()
                            .map(|c| {
                                let n = match c {
                                    Value::Number(n) => n.as_u64(),
                                    Value::String(s) => {
                                        let s = s.trim();
                                        match s.as_bytes() {
                                            [b] if b.is_ascii_alphabetic() => {
                                                Some(u64::from(b.to_ascii_uppercase() - b'A'))
                                            }
                                            _ => s.parse::<u64>().ok(),
                                        }
                                    }
                                    _ => None,
                                };
                                n.filter(|n| *n < 26).map(|n| n as u8).ok_or_else(|| {
                                    Refusal::Invalid(format!("no camera {c}: give a letter (A, B…) or a number from 0"))
                                })
                            })
                            .collect::<Result<_, _>>()?,
                    ),
                };
                let base = index.map(|i| seq.layouts[i].clone());
                let start = ms(p, "start_ms").or(base.as_ref().map(|l| l.start_ms)).unwrap_or(self.playhead);
                let end = ms(p, "end_ms").or(base.as_ref().map(|l| l.end_ms)).unwrap_or(start + 5_000);
                if end <= start {
                    return Err(Refusal::Invalid("`end_ms` must be after `start_ms`".into()));
                }
                if seq.layouts.iter().enumerate().any(|(i, l)| Some(i) != index && l.start_ms < end && start < l.end_ms)
                {
                    return Err(Refusal::Invalid("another layout stretch is there".into()));
                }
                // following the speaker: each camera's voice on a sound track with clips, in order
                let follow = match p.get("follow").and_then(Value::as_bool) {
                    None => base.as_ref().and_then(|l| l.follow.clone()),
                    Some(false) => None,
                    Some(true) => {
                        // each camera on its own voice (a guest's camera on theirs)
                        let mics = self.follow_mics();
                        let cuts = self
                            .owned()
                            .map(|o| lightair_render::speaker::follow(o.view(), &mics, start, end))
                            .unwrap_or_default();
                        Some(lightair_render::edit::Follow { mics, cuts })
                    }
                };
                let mut l = base.unwrap_or(lightair_render::edit::CamLayout {
                    start_ms: start,
                    end_ms: end,
                    kind: kind.unwrap_or(lightair_render::edit::LayoutKind::Bubble),
                    style: Default::default(),
                    move_ms: 400,
                    ease: 0,
                    cams: Vec::new(),
                    follow: None,
                    custom: None,
                });
                l.start_ms = start;
                l.end_ms = end;
                if let Some(k) = kind {
                    l.kind = k;
                }
                if let Some(c) = custom {
                    l.kind = lightair_render::edit::LayoutKind::Yours;
                    l.custom = Some(c);
                }
                if let Some(c) = cams {
                    l.cams = c;
                }
                if let Some(m) = ms(p, "move_ms") {
                    l.move_ms = m.min(5_000);
                }
                if let Some(e) = p.get("ease").and_then(Value::as_i64) {
                    l.ease = e.clamp(0, 1);
                }
                l.follow = follow;
                // a layout of your own with a Speaker slot follows whoever's loudest
                let speaker_slot = l.kind == lightair_render::edit::LayoutKind::Yours
                    && l.custom.and_then(|id| seq.custom_layout(id)).is_some_and(|c| {
                        c.ratios
                            .iter()
                            .any(|(_, sl)| sl.iter().any(|s| s.shows == lightair_render::edit::SlotShows::Speaker))
                    });
                if l.follow.is_none() && speaker_slot {
                    let mics = self.follow_mics();
                    let cuts = self
                        .owned()
                        .map(|o| lightair_render::speaker::follow(o.view(), &mics, start, end))
                        .unwrap_or_default();
                    l.follow = Some(lightair_render::edit::Follow { mics, cuts });
                }
                let shown = l.clone();
                let mut at = 0;
                self.edit(|s| {
                    if let Some(i) = index {
                        s.layouts.remove(i);
                    }
                    at = s.layouts.partition_point(|o| o.start_ms < l.start_ms);
                    s.layouts.insert(at, l);
                });
                Ok(layout_json(at, &shown))
            }
            "editor.layouts.remove" => {
                self.on_canvas(p)?;
                let i = p
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| Refusal::Invalid("`index` (the stretch's) is needed".into()))?
                    as usize;
                if self.seq().is_none_or(|s| i >= s.layouts.len()) {
                    return Err(Refusal::NotFound(format!("no layout stretch {i}")));
                }
                self.edit(|s| {
                    s.layouts.remove(i);
                });
                Ok(json!({"removed": i}))
            }
            "editor.markers.add" | "editor.markers.remove" => {
                self.on_canvas(p)?;
                let at = ms(p, "at_ms").unwrap_or(self.playhead);
                let add = method.ends_with("add");
                // a clip's marker (at a time of the timeline, kept at the clip's medium's time)
                let clip = match text(p, "clip") {
                    Some(c) => Some(self.clip_named(c)?),
                    None => None,
                };
                let colour = p
                    .get("colour")
                    .and_then(Value::as_str)
                    .and_then(|c| u32::from_str_radix(c.trim_start_matches('#'), 16).ok());
                let name = text(p, "name").unwrap_or_default().to_string();
                let note = text(p, "note").unwrap_or_default().to_string();
                let len = ms(p, "len_ms").unwrap_or(0);
                self.edit(|s| match (clip, add) {
                    (None, true) => {
                        if !s.markers.iter().any(|m| m.at_ms == at) {
                            let mut m = lightair_render::sequence::Marker::at(at);
                            m.name = name;
                            m.note = note;
                            m.len_ms = len;
                            m.colour = colour;
                            s.add_marker(m);
                        }
                    }
                    (None, false) => s.markers.retain(|m| m.at_ms.abs_diff(at) > 40),
                    (Some(id), true) => {
                        if let Some(c) = s.clip_mut(id)
                            && let Some(src) = c.source_at(at)
                        {
                            let mut m = lightair_render::sequence::ClipMarker::at(src);
                            m.name = name;
                            m.note = note;
                            m.len_ms = len;
                            m.colour = colour;
                            c.markers.push(m);
                            c.markers.sort_by_key(|m| m.at_ms);
                        }
                    }
                    (Some(id), false) => {
                        if let Some(c) = s.clip_mut(id) {
                            let src = c.source_at(at).unwrap_or(c.in_ms);
                            c.markers.retain(|m| m.at_ms.abs_diff(src) > 40);
                        }
                    }
                });
                Ok(self.markers_answer())
            }
            _ => Err(Refusal::NotFound(format!("no method {method}"))),
        }
    }

    /// A change to the canvas shown, made and saved (an undo step).
    pub(super) fn edit(&mut self, f: impl FnOnce(&mut lightair_render::sequence::SeqMut)) {
        if self.apply(f) {
            self.commit();
        }
    }

    /// A change to the project as a whole, made and saved (an undo step).
    fn edit_project(&mut self, f: impl FnOnce(&mut Project)) {
        if self.apply_project(f) {
            self.commit();
        }
    }

    /// The canvas a call names (`canvas`) shown first; else the one shown.
    fn on_canvas(&mut self, p: &Value) -> Result<(), Refusal> {
        if self.project.is_none() {
            return Err(no_project());
        }
        if let Some(c) = text(p, "canvas") {
            let id = self.canvas_named(c)?;
            if id != self.canvas {
                self.canvas = id;
                self.compound_trail.clear();
                self.picked.clear();
                self.selected = None;
            }
        }
        Ok(())
    }

    fn project_named(&self, key: &str) -> Result<Id, Refusal> {
        let ws = self.workspace.clone().ok_or_else(|| Refusal::State("no workspace is open".into()))?;
        let list = Project::list(&ws);
        list.iter()
            .find(|p| p.id.to_string() == key)
            .or_else(|| list.iter().find(|p| p.name.eq_ignore_ascii_case(key)))
            .map(|p| p.id)
            .ok_or_else(|| Refusal::NotFound(format!("no project {key}")))
    }

    fn canvas_named(&self, key: &str) -> Result<Id, Refusal> {
        let p = self.project.as_ref().ok_or_else(no_project)?;
        p.canvases
            .iter()
            .find(|c| c.id.to_string() == key)
            .or_else(|| p.canvases.iter().find(|c| c.name.eq_ignore_ascii_case(key)))
            .map(|c| c.id)
            .ok_or_else(|| Refusal::NotFound(format!("no canvas {key}")))
    }

    fn media_named(&self, key: &str) -> Result<Id, Refusal> {
        let p = self.project.as_ref().ok_or_else(no_project)?;
        p.media
            .iter()
            .find(|m| m.id.to_string() == key)
            .or_else(|| p.media.iter().find(|m| m.name.eq_ignore_ascii_case(key)))
            .map(|m| m.id)
            .ok_or_else(|| Refusal::NotFound(format!("no medium {key} in the project (editor.media.list)")))
    }

    fn clip_named(&self, key: &str) -> Result<Id, Refusal> {
        // (a raw recording's scene by its name, when there's one of it)
        let named = |s: &lightair_render::sequence::Sequence| {
            let p = self.project.as_ref()?;
            let of = |c: &&Clip| c.is_scene() && c.compound.and_then(|k| p.compound(k)).is_some_and(|k| k.name.eq_ignore_ascii_case(key));
            let mut all = s.tracks.iter().flat_map(|t| &t.clips).filter(of);
            all.next().filter(|_| all.next().is_none()).map(|c| c.id)
        };
        if let Some(scene) = self.seq().filter(|_| id_of(key).is_none()).and_then(named) {
            return Ok(scene);
        }
        let id = id_of(key).ok_or_else(|| {
            Refusal::Invalid(format!("{key} isn't a clip id, nor the name of one scene here (editor.timeline.get lists them)"))
        })?;
        self.seq()
            .and_then(|s| s.clip(id))
            .map(|c| c.id)
            .ok_or_else(|| Refusal::NotFound(format!("no clip {key} on this canvas")))
    }

    /// The canvas's markers: the timeline's, and each clip's (at their place on the timeline).
    fn markers_answer(&self) -> Value {
        let markers = self.seq().map(|s| s.markers.clone()).unwrap_or_default();
        let clips: Vec<Value> = self
            .seq()
            .map(|s| {
                s.tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .flat_map(|c| {
                        c.markers.iter().filter_map(move |m| {
                            c.marker_time(m).map(|at| {
                                json!({"clip": c.id, "at_ms": at, "source_ms": m.at_ms, "len_ms": m.len_ms, "name": m.name, "note": m.note, "colour": m.colour})
                            })
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        json!({"markers": markers, "clip_markers": clips})
    }

    fn clip_ids(&self) -> Vec<Id> {
        self.seq().map(|s| s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.id)).collect()).unwrap_or_default()
    }

    fn clip_answer(&self, clip: Id) -> Value {
        let Some(view) = self.view() else { return json!({}) };
        let Some((t, _)) = view.find(clip) else { return json!({}) };
        let Some(c) = view.seq.clip(clip) else { return json!({}) };
        clip_json(c, name_of(&view, c), t)
    }

    // ------------------------------------------------------------ answers

    fn api_projects(&self) -> Answer {
        let ws = self.workspace.clone().ok_or_else(|| Refusal::State("no workspace is open".into()))?;
        let open = self.project.as_ref().map(|p| p.id);
        let list: Vec<Value> = Project::list(&ws)
            .into_iter()
            .map(|p| {
                json!({"id": p.id, "name": p.name, "modified_ms": p.modified_ms, "duration_ms": p.duration_ms, "size": [p.size.0, p.size.1], "canvases": p.canvases, "open": open == Some(p.id), "newer": p.newer})
            })
            .collect();
        Ok(json!({"projects": list}))
    }

    fn api_canvases(&self) -> Answer {
        let p = self.project.as_ref().ok_or_else(no_project)?;
        Ok(json!({"canvases": p.canvases.iter().map(|c| json!({
            "id": c.id,
            "name": c.name,
            "size": [c.sequence.size.0, c.sequence.size.1],
            "fps": c.sequence.fps,
            "duration_ms": c.sequence.duration_ms(),
            "shown": c.id == self.canvas,
        })).collect::<Vec<_>>()}))
    }

    fn api_timeline(&self) -> Answer {
        let view = self.view().ok_or_else(no_project)?;
        let tracks: Vec<Value> = view
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| {
                json!({
                    "index": i,
                    "id": t.id,
                    "name": super::docked::track_name(view.seq, i),
                    "kind": if t.kind == TrackKind::Video { "video" } else { "audio" },
                    "muted": t.muted, "hidden": t.hidden, "locked": t.locked, "solo": t.solo, "gain_db": t.gain_db, "pan": t.pan,
                    "clips": t.clips.iter().map(|c| clip_json(c, name_of(&view, c), i)).collect::<Vec<_>>(),
                })
            })
            .collect();
        let name = self.canvas_label().unwrap_or_default();
        Ok(json!({
            "project": self.project.as_ref().map(|p| json!({"id": p.id, "name": p.name})),
            "canvas": {"id": self.canvas, "name": name},
            "size": [view.size.0, view.size.1],
            "fps": view.fps,
            "duration_ms": view.duration_ms(),
            "duration": short(view.duration_ms()),
            "playhead_ms": self.playhead,
            "markers": view.markers,
            "tracks": tracks,
        }))
    }

    fn api_media(&self) -> Answer {
        let p = self.project.as_ref().ok_or_else(no_project)?;
        Ok(json!({"media": p.media.iter().map(|m| json!({
            "id": m.id,
            "name": m.name,
            "kind": match m.kind { MediaKind::Video => "video", MediaKind::Audio => "audio", MediaKind::Image => "image", MediaKind::Composition => "composition" },
            "duration_ms": m.duration_ms,
            "path": m.path,
            "used": p.media_used(m.id),
            "bin": m.bin,
            "tags": m.tags,
            "rating": m.rating(),
            "rejected": m.rejected(),
            "facts": m.facts().map(|f| json!({
                "frame_rate": f.rate_label(),
                "codec": f.codec,
                "timecode": f.timecode_label(),
                "reel": f.reel,
                "created": f.created,
            })),
            "proxy": m.proxy(),
        })).collect::<Vec<_>>()}))
    }
}

/// A size as asked: [width, height], or a shape's name.
fn size_of(p: &Value) -> Option<(u32, u32)> {
    match p.get("size")? {
        Value::Array(a) if a.len() == 2 => {
            Some((a[0].as_u64()? as u32, a[1].as_u64()? as u32)).filter(|(w, h)| *w >= 16 && *h >= 16)
        }
        Value::String(s) => match s.to_lowercase().as_str() {
            "landscape" => Some((1920, 1080)),
            "vertical" => Some((1080, 1920)),
            "square" => Some((1080, 1080)),
            "portrait" => Some((1080, 1350)),
            _ => None,
        },
        _ => None,
    }
}

fn track_of(p: &Value) -> Option<usize> {
    p.get("track").and_then(Value::as_u64).map(|t| t as usize)
}

fn no_project() -> Refusal {
    Refusal::State("no Editor project is open (editor.projects.open or editor.projects.new)".into())
}

/// A clip's name: its words, or its medium's.
fn name_of(view: &lightair_render::sequence::SeqRef, c: &Clip) -> String {
    if c.adjustment {
        return "Adjustment layer".into();
    }
    if let Some(name) = super::multicam_name(view, c) {
        return name;
    }
    match &c.content {
        Some(content) => super::looks::content_name(content),
        None => match c.compound.and_then(|id| view.compound(id)) {
            Some(inner) => inner.name.clone(),
            None => view.media(c.media).map_or_else(|| "a clip".into(), |m| m.name.clone()),
        },
    }
}

/// A key on one clip: taken away (`remove`), or made there with its value and ease.
fn key_one(
    c: &mut Clip,
    prop: &str,
    at: u64,
    remove: bool,
    value: Option<f32>,
    ease: Option<lightair_render::keys::Ease>,
) {
    let there = super::kit::has_key(c, prop, at);
    if remove {
        if there {
            super::kit::toggle_prop(c, prop, at);
        }
        return;
    }
    if !there {
        super::kit::toggle_prop(c, prop, at);
    }
    if let Some(v) = value {
        super::kit::set_prop(c, prop, at, v);
    }
    if let Some(e) = ease {
        c.set_ease(prop, at, e);
    }
}

#[cfg(test)]
#[path = "tests/api_keys.rs"]
mod tests;
