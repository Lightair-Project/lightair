//! "Speed up typing and idle" on a take (Speed tab, docs/plans/screen-studio.md): the typing
//! and idle stretches found in the take's input log (idle ones also by how still the picture
//! is) become ordinary speed segments on the take's clips, eased in and out, in one undo step.

use gpui_kit::component::Disableable;
use lightair_render::sequence::Clip;
use lightair_render::speedup::{self, Kind, Options, Picture, Stretch};

use super::looks::{label_hint, with_hint};
use super::*;

/// The settings, the search going on, and what the last one did.
pub(super) struct Speedup {
    opts: Options,
    busy: Option<Id>,
    last: Option<Outcome>,
    /// What the last run said, shown under its button until the next run (the clip it was for).
    result: Option<(Id, String)>,
}

impl Default for Speedup {
    fn default() -> Self {
        Speedup { opts: Options { typing: 4.0, idle: 8.0, ..Options::default() }, busy: None, last: None, result: None }
    }
}

#[derive(Clone)]
struct Outcome {
    clip: Id,
    stretches: Vec<Stretch>,
    saved_ms: u64,
    message: String,
}

impl EditSession {
    /// The take a clip shows, when its input log can be read.
    fn speedup_take(&self, c: &Clip) -> Option<Media> {
        // (inside a scene its sound is the show's: it's sped up there)
        if self.outer_scene().is_some() {
            return None;
        }
        if c.is_scene() {
            return self.screens_in(c).into_iter().next().map(|s| s.1);
        }
        let m = self.medium(c.media)?;
        let folder = m.studio_take.as_ref()?;
        (c.content.is_none() && folder.join("input.bin").is_file()).then(|| m.clone())
    }

    /// The take screens of scene `c` whose input log can be read, where they are in it.
    fn screens_in(&self, c: &Clip) -> Vec<(Clip, Media)> {
        let inside = c.compound.and_then(|id| self.project.as_ref()?.compound(id));
        let clips = inside.into_iter().flat_map(|k| &k.sequence.tracks).filter(|t| !t.hidden).flat_map(|t| &t.clips);
        clips
            .filter_map(|c| Some((c.clone(), self.medium(c.media)?.clone())))
            .filter(|(_, m)| m.screen.is_some() && m.studio_take.as_ref().is_some_and(|f| f.join("input.bin").is_file()))
            .collect()
    }

    /// `found` in the file of a screen in scene `c`, on the scene's own time.
    fn in_scene(&self, c: &Clip, found: &[Stretch]) -> Vec<Stretch> {
        let screens = self.screens_in(c);
        let Some(first) = screens.first().map(|s| s.1.id) else { return Vec::new() };
        let mut out = Vec::new();
        for (s, _) in screens.iter().filter(|s| s.1.id == first) {
            for f in found.iter().filter(|f| f.start_ms < s.out_ms && f.end_ms > s.in_ms) {
                let own = |t: u64| s.start_ms + t.clamp(s.in_ms, s.out_ms) - s.in_ms;
                out.push(Stretch { start_ms: own(f.start_ms), end_ms: own(f.end_ms), ..*f });
            }
        }
        out.sort_by_key(|s| s.start_ms);
        out
    }

    /// The take's typing and idle stretches searched for on a thread; then made faster.
    pub(super) fn start_speedup(&mut self, clip: Id, opts: Options, cx: &mut Context<Self>) -> Result<(), String> {
        if self.speedup.busy.is_some() {
            return Err("already looking for stretches to speed up".into());
        }
        let c = self.seq().and_then(|s| s.clip(clip)).cloned().ok_or("no such clip")?;
        let m = self.speedup_take(&c).ok_or("only a raw recording that kept its keys and pointer can be sped up")?;
        self.speedup.opts = opts;
        self.speedup.busy = Some(clip);
        self.speedup.result = None;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = (|| {
                let log = m.take_log().ok_or("its pointer, clicks and keys can't be read")?;
                let mut found = speedup::detect(&log, m.duration_ms, None, &opts);
                // idle only where the picture is still too: read when there's any idle
                if found.iter().any(|s| s.kind == Kind::Idle) {
                    let every = 500;
                    let aspect = m.width.max(1) as f32 / m.height.max(1) as f32;
                    let file = m.proxy().unwrap_or_else(|| m.path.clone());
                    if let Ok((frames, _)) = lightair_render::media::filmstrip(&file, m.duration_ms, every, 48, aspect)
                    {
                        let picture = Picture::of_frames(&frames, every);
                        found = speedup::detect(&log, m.duration_ms, Some(&picture), &opts);
                    }
                }
                Ok(found)
            })();
            let _ = tx.send(Done::SpedUp(clip, r));
        });
        cx.notify();
        Ok(())
    }

    pub(super) fn take_sped_up(&mut self, clip: Id, r: Result<Vec<Stretch>, String>, cx: &mut Context<Self>) {
        self.speedup.busy = None;
        let opts = self.speedup.opts;
        let message = match r {
            Err(e) => format!("Couldn't read the take's input: {e}"),
            Ok(found) if found.is_empty() => {
                self.speedup.last = Some(Outcome { clip, stretches: found, saved_ms: 0, message: String::new() });
                "No typing or idle stretches long enough to speed up.".to_string()
            }
            Ok(found) => {
                // a scene: on its own time, each stretch at one speed (its objects are drawn on the canvas)
                let scene = self.seq().and_then(|s| s.clip(clip)).filter(|c| c.is_scene()).cloned();
                let ease = if scene.is_some() { 0 } else { opts.ease_ms };
                let mut found = scene.map(|c| self.in_scene(&c, &found)).unwrap_or(found);
                // (those of the recording this clip has none of aren't its own)
                let has = self.seq().and_then(|s| s.clip(clip)).map(|c| (c.in_ms, c.out_ms));
                found.retain(|f| has.is_none_or(|(a, b)| f.start_ms < b && a < f.end_ms));
                let group = self.seq().map(|s| s.linked(clip)).unwrap_or_else(|| vec![clip]);
                let before = self.seq().map_or(0, |s| s.duration_ms());
                let mut made = 0;
                // one undo step; the magnet closes the gaps as for any edit
                self.change(|s| made = speedup::apply(s, &group, &found, ease), cx);
                let saved = before.saturating_sub(self.seq().map_or(0, |s| s.duration_ms()));
                let message = if found.is_empty() {
                    "No typing or idle stretches long enough to speed up.".to_string()
                } else if made == 0 {
                    "Nothing changed: the clip is already sped up or ramped there.".to_string()
                } else {
                    format!(
                        "Sped up {made} stretch{} · {:.1} s shorter.",
                        if made == 1 { "" } else { "es" },
                        saved as f32 / 1000.0
                    )
                };
                self.speedup.last = Some(Outcome { clip, stretches: found, saved_ms: saved, message: message.clone() });
                message
            }
        };
        self.speedup.result = Some((clip, message));
        cx.notify();
    }

    /// The Speed up section of a take's Speed tab.
    pub(super) fn speedup_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        if self.speedup_take(c).is_none() {
            return body;
        }
        let cid = c.id;
        let o = self.speedup.opts;
        let busy = self.speedup.busy.is_some();
        // the last result stays under the button (it grows open, and is kept while it closes)
        let shown = self.speedup.result.as_ref().filter(|r| r.0 == cid).map(|r| r.1.clone());
        let row = |key: &'static str,
                   name: &'static str,
                   v: f32,
                   set: fn(&mut Options, f32),
                   tip: &'static str,
                   cx: &mut Context<Self>| {
            with_hint(
                self.number(
                    SharedString::from(key),
                    name,
                    v,
                    format!("{v:.1}×"),
                    0.1,
                    0.5,
                    None,
                    std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                        set(&mut this.speedup.opts, v.clamp(1.5, 16.0));
                        cx.notify();
                    }),
                    cx,
                ),
                tip,
            )
        };
        let typing = row(
            "ed-speedup-typing",
            "Typing",
            o.typing,
            |o, v| o.typing = v,
            "How fast stretches of steady typing play.",
            cx,
        );
        let idle = row(
            "ed-speedup-idle",
            "Idle",
            o.idle,
            |o, v| o.idle = v,
            "How fast stretches where nothing is typed, clicked or moved, and the screen is still, play.",
            cx,
        );
        body.child(label_hint("SPEED UP TYPING AND IDLE", "Finds the typing and the quiet stretches in this take and plays them faster, with a short ease in and out. They become ordinary speed segments you can change or remove one by one. One undo step puts it back."))
            .child(typing)
            .child(idle)
            .child(
                Button::new("ed-speedup-go")
                    .label(if busy { "Looking…" } else { "Speed up typing and idle" })
                    .icon(ui::icon("fast-forward"))
                    .xsmall()
                    .outline()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let opts = this.speedup.opts;
                        if let Err(e) = this.start_speedup(cid, opts, cx) {
                            this.note = Some(e.into());
                            cx.notify();
                        }
                    })),
            )
            .child(crate::ui::motion::reveal("ed-speedup-result", 8., shown.is_some(), move || {
                div()
                    .text_size(px(11.))
                    .text_color(tok::text_secondary())
                    .child(shown.unwrap_or_default())
            }))
    }

    /// The last search's outcome, for the Remote API.
    pub(super) fn speedup_json(&self, clip: Id) -> serde_json::Value {
        let o = self.speedup.opts;
        let last = self.speedup.last.as_ref().filter(|l| l.clip == clip).map(|l| {
            serde_json::json!({
                "message": l.message,
                "saved_ms": l.saved_ms,
                "stretches": l.stretches.iter().map(|s| serde_json::json!({
                    "start_ms": s.start_ms,
                    "end_ms": s.end_ms,
                    "speed": s.speed,
                    "kind": if s.kind == Kind::Typing { "typing" } else { "idle" },
                })).collect::<Vec<_>>(),
            })
        });
        serde_json::json!({
            "clip": clip,
            "busy": self.speedup.busy == Some(clip),
            "typing": o.typing,
            "idle": o.idle,
            "last": last,
        })
    }

    /// `editor.speedup.set`: the settings given (`typing`, `idle`, `min_typing_ms`, `min_idle_ms`,
    /// `ease_ms`) and the search started on the clip's take.
    pub(super) fn api_speedup(
        &mut self,
        clip: Id,
        p: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut o = self.speedup.opts;
        let num = |k: &str| p.get(k).and_then(serde_json::Value::as_f64);
        if let Some(v) = num("typing") {
            o.typing = (v as f32).clamp(1.5, 16.0);
        }
        if let Some(v) = num("idle") {
            o.idle = (v as f32).clamp(1.5, 16.0);
        }
        if let Some(v) = num("min_typing_ms") {
            o.min_typing_ms = (v as u64).max(500);
        }
        if let Some(v) = num("min_idle_ms") {
            o.min_idle_ms = (v as u64).max(1_000);
        }
        if let Some(v) = num("ease_ms") {
            o.ease_ms = (v as u64).min(2_000);
        }
        self.pick_only(Some(clip));
        self.tab = InspectorTab::Speed;
        self.start_speedup(clip, o, cx)
    }
}
