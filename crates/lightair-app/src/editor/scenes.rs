//! Detect Scenes (docs/plans/editor-timeline-extras.md, E2-03): Clip › Detect Scenes… on a video
//! clip opens a popover under it with Sensitivity and Add as (Markers or Cuts). Detect reads the
//! clip's frames once on a thread (progress shown, Cancel stops it; the scores are kept in the
//! cache, `lightair_render::scenes`), then the candidate cuts are drawn on the clip as dashed
//! ticks and the main button becomes "Add n markers" or "Cut at n". Moving Sensitivity or the
//! choice re-evaluates at once from the scores read. Apply is the only time the timeline changes,
//! and one undo step.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Disableable;
use lightair_render::scenes::{self, Scores};
use lightair_render::sequence::ClipMarker;

use super::docked::clip_name;
use super::*;

enum Phase {
    Setup,
    Reading(f32, Arc<AtomicBool>),
    Done(Arc<Scores>),
    Failed(String),
}

/// The popover open on a clip.
pub(super) struct Scenes {
    clip: Id,
    sens: u32,
    cuts: bool,
    phase: Phase,
    /// Applied as soon as the scores are in (the API's).
    auto: bool,
    at: Point<Pixels>,
}

impl EditSession {
    /// Whether `c` is a video clip scenes can be found in.
    fn scannable(&self, c: &lightair_render::sequence::Clip) -> bool {
        c.content.is_none() && c.compound.is_none() && c.angle.is_none() && !c.adjustment && self.medium(c.media).is_some_and(|m| m.kind == MediaKind::Video)
    }

    /// Clip › Detect Scenes…: its popover under the picked video clip.
    pub(super) fn open_scenes(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.selected.and_then(|id| self.seq().and_then(|s| s.clip(id)).cloned()).filter(|c| self.scannable(c)) else {
            self.note = Some("Pick a video clip to find its scenes.".into());
            cx.notify();
            return;
        };
        self.close_scenes();
        let at = self.scenes_anchor(c.id);
        self.scenes = Some(Scenes { clip: c.id, sens: 55, cuts: false, phase: Phase::Setup, auto: false, at });
        cx.notify();
    }

    /// Over the clip, at its start (window points): the popover opens upward, so the clip and its ticks stay in view.
    fn scenes_anchor(&self, clip: Id) -> Point<Pixels> {
        let b = self.timeline_bounds.borrow().unwrap_or_default();
        let (Some(seq), Some((ti, _))) = (self.seq(), self.seq().and_then(|s| s.find(clip))) else { return b.origin };
        let c = seq.clip(clip).unwrap();
        let y = self.track_top(ti).unwrap_or(f32::from(b.origin.y)) - 4.0;
        point(b.origin.x + px((HEADER_W + self.x_of(c.start_ms)).max(HEADER_W)), px(y))
    }

    pub(super) fn close_scenes(&mut self) {
        if let Some(Scenes { phase: Phase::Reading(_, stop), .. }) = &self.scenes {
            stop.store(true, Ordering::Relaxed);
        }
        self.scenes = None;
    }

    /// Reads the clip (or finds the scores kept from an earlier reading).
    pub(super) fn detect_scenes(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.scenes else { return };
        let clip = s.clip;
        let Some(c) = self.seq().and_then(|q| q.clip(clip)).cloned() else { return };
        let Some(m) = self.medium(c.media).cloned() else { return };
        let range = (c.in_ms, c.out_ms);
        let file = scenes::scores_file(&m, range);
        if let Some(found) = Scores::load(&file) {
            self.take_scenes(clip, Ok(found), cx);
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(s) = &mut self.scenes {
            s.phase = Phase::Reading(0.0, stop.clone());
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut shown = 0u32;
            let r = scenes::analyse(&m, range, |f| {
                let pct = (f * 100.0) as u32;
                if pct > shown {
                    shown = pct;
                    let _ = tx.send(Done::SceneProgress(clip, f));
                }
                !stop.load(Ordering::Relaxed)
            });
            let r = match r {
                _ if stop.load(Ordering::Relaxed) => Err(String::new()),
                Ok(sc) => {
                    let _ = sc.save(&file);
                    Ok(sc)
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Done::Scenes(clip, r));
        });
        cx.notify();
    }

    pub(super) fn take_scene_progress(&mut self, clip: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(Scenes { clip: c, phase: Phase::Reading(p, _), .. }) = &mut self.scenes
            && *c == clip
        {
            *p = f;
            cx.notify();
        }
    }

    pub(super) fn take_scenes(&mut self, clip: Id, r: Result<Scores, String>, cx: &mut Context<Self>) {
        let Some(s) = self.scenes.as_mut().filter(|s| s.clip == clip) else { return };
        match r {
            Ok(sc) => {
                s.phase = Phase::Done(Arc::new(sc));
                if s.auto {
                    self.apply_scenes(cx);
                    self.scenes = None;
                }
            }
            Err(e) if e.is_empty() => self.scenes = None,
            Err(e) => s.phase = Phase::Failed(e),
        }
        cx.notify();
    }

    /// The cuts found at the sensitivity, as times on the clip's medium.
    fn scene_cuts(&self) -> Vec<u64> {
        let Some(Scenes { clip, sens, phase: Phase::Done(sc), .. }) = &self.scenes else { return Vec::new() };
        let Some(c) = self.seq().and_then(|q| q.clip(*clip)) else { return Vec::new() };
        scenes::cuts(sc, *sens).into_iter().filter(|t| *t > c.in_ms && *t < c.out_ms).collect()
    }

    /// Dashed ticks on the clip where the candidate cuts are.
    pub(super) fn scene_ticks(&self, c: &lightair_render::sequence::Clip) -> Vec<AnyElement> {
        if self.scenes.as_ref().is_none_or(|s| s.clip != c.id) {
            return Vec::new();
        }
        let pps = self.pps();
        self.scene_cuts()
            .into_iter()
            .filter_map(|t| c.marker_time(&ClipMarker::at(t)))
            .map(|at| {
                let x = (at - c.start_ms) as f32 / 1000.0 * pps;
                div().absolute().top_0().bottom_0().left(px(x)).w(px(1.)).border_l_1().border_dashed().border_color(tok::canvas_guide()).into_any_element()
            })
            .collect()
    }

    /// Markers or cuts made at the candidates (one undo step).
    pub(super) fn apply_scenes(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.scenes else { return };
        let (clip, as_cuts) = (s.clip, s.cuts);
        let src = self.scene_cuts();
        if src.is_empty() {
            return;
        }
        let Some(c) = self.seq().and_then(|q| q.clip(clip)).cloned() else { return };
        let times: Vec<u64> = src.iter().filter_map(|t| c.marker_time(&ClipMarker::at(*t))).collect();
        let n = times.len();
        if as_cuts {
            self.change(
                |s| {
                    let mut family = s.linked(clip);
                    for at in &times {
                        for id in family.iter_mut() {
                            if let Some(next) = s.split(*id, *at) {
                                *id = next;
                            }
                        }
                    }
                },
                cx,
            );
        } else {
            self.change(
                |s| {
                    if let Some(c) = s.clip_mut(clip) {
                        for (i, t) in src.iter().enumerate() {
                            let mut m = ClipMarker::at(*t);
                            m.name = format!("Scene {}", i + 2);
                            c.markers.push(m);
                        }
                        c.markers.sort_by_key(|m| m.at_ms);
                    }
                },
                cx,
            );
        }
        self.note = Some(if as_cuts { format!("Cut at {n} scene changes") } else { format!("{n} scene markers added") }.into());
        self.scenes = None;
        cx.notify();
    }

    /// The popover (over every panel), when open.
    pub(super) fn scenes_popover(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (clip, sens, as_cuts, at) = {
            let s = self.scenes.as_ref()?;
            (s.clip, s.sens, s.cuts, s.at)
        };
        let Some(c) = self.seq().and_then(|q| q.clip(clip)).cloned() else {
            self.scenes = None;
            return None;
        };
        let name = self.view().map(|v| clip_name(&v, &c)).unwrap_or_default();
        let cuts = self.scene_cuts();
        let phase = match &self.scenes.as_ref()?.phase {
            Phase::Setup => 0,
            Phase::Reading(..) => 1,
            Phase::Done(_) => 2,
            Phase::Failed(_) => 3,
        };
        let progress = match &self.scenes.as_ref()?.phase {
            Phase::Reading(f, _) => *f,
            _ => 0.0,
        };
        let failed = match &self.scenes.as_ref()?.phase {
            Phase::Failed(e) => e.clone(),
            _ => String::new(),
        };
        let field = crate::number_field::Field {
            key: SharedString::from("ed-scenes-sens"),
            label: div().into_any_element(),
            value: sens as f32,
            text: format!("{sens}"),
            step: 0.5,
            snap: 1.0,
            reset: Some(55.0),
            apply: Rc::new(move |this: &mut Self, v, cx| {
                if let Some(s) = &mut this.scenes {
                    s.sens = v.round().clamp(0.0, 100.0) as u32;
                }
                cx.notify();
            }),
        };
        let mut card = div()
            .id("ed-scenes-popover")
            .occlude()
            .w(px(300.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_size(px(12.))
            .text_color(tok::text())
            .child(div().font_weight(FontWeight::MEDIUM).child("Detect scenes"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(tok::text_secondary()).child("Sensitivity"))
                    .child(ui::info("ed-scenes-sens-info", "Higher finds more cuts, including softer ones such as a fade or a change of angle."))
                    .child(div().flex_1())
                    .child(div().w(px(72.)).child(crate::number_field::field(&self.number_fields, field, cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(tok::text_secondary()).child("Add as"))
                    .child(ui::info("ed-scenes-as-info", "Markers only notes where scenes change. Cuts splits the clip there, so each scene is its own clip."))
                    .child(div().flex_1())
                    .child(div().w(px(140.)).child(self.segmented(
                        SharedString::from("ed-scenes-as"),
                        &[("Markers", false), ("Cuts", true)],
                        as_cuts,
                        |this, v, cx| {
                            if let Some(s) = &mut this.scenes {
                                s.cuts = v;
                            }
                            cx.notify();
                        },
                        cx,
                    ))),
            );
        card = match phase {
            1 => card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().h(px(4.)).rounded_full().bg(tok::bg_app()).child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(progress.clamp(0.0, 1.0)))))
                    .child(div().w(px(32.)).font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(format!("{:.0}%", progress * 100.0))),
            ),
            2 => card.child(
                div().flex().items_center().gap_1().text_color(tok::text_secondary()).child(ui::icon("check").size(px(12.))).child(div().min_w_0().truncate().child(format!("{} scenes found in {name}", cuts.len() + 1))),
            ),
            3 => card.child(div().text_color(rgb(0xF87171)).child(failed)),
            _ => card,
        };
        let main = match phase {
            2 if cuts.is_empty() => Button::new("ed-scenes-go").label("No scenes found").xsmall().outline().disabled(true),
            2 => Button::new("ed-scenes-go")
                .label(if as_cuts { format!("Cut at {}", cuts.len()) } else { format!("Add {} markers", cuts.len()) })
                .xsmall()
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.apply_scenes(cx))),
            1 => Button::new("ed-scenes-go").label("Reading…").xsmall().outline().loading(true),
            _ => Button::new("ed-scenes-go").label("Detect").xsmall().primary().on_click(cx.listener(|this, _, _, cx| this.detect_scenes(cx))),
        };
        let card = card.child(
            div().flex().justify_end().gap_2().child(Button::new("ed-scenes-cancel").label("Cancel").xsmall().ghost().on_click(cx.listener(|this, _, _, cx| {
                this.close_scenes();
                cx.notify();
            }))).child(main),
        );
        Some(div().absolute().size_0().child(deferred(anchored().position(at).anchor(Anchor::BottomLeft).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2)).into_any_element())
    }

    /// For the check driver: `open`, `detect`, `as-cuts`, `apply`, `sens <n>`, `close`.
    pub fn check_scenes(&mut self, what: &str, cx: &mut Context<Self>) {
        let mut it = what.split_whitespace();
        match it.next().unwrap_or("") {
            "open" => {
                let first = self.seq().and_then(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).find(|c| self.scannable(c)).map(|c| c.id));
                self.pick_only(first);
                self.open_scenes(cx);
            }
            "detect" => self.detect_scenes(cx),
            "as-cuts" => {
                if let Some(s) = &mut self.scenes {
                    s.cuts = true;
                }
            }
            "sens" => {
                if let (Some(s), Some(v)) = (&mut self.scenes, it.next().and_then(|v| v.parse().ok())) {
                    s.sens = v;
                }
            }
            "apply" => self.apply_scenes(cx),
            "close" => self.close_scenes(),
            _ => {}
        }
        cx.notify();
    }

    /// The Remote API's: reading begins (`apply`: "markers" or "cuts" when it ends), or its state.
    pub(super) fn scenes_api(&mut self, clip: Id, sens: u32, apply: Option<bool>, cx: &mut Context<Self>) -> Result<(), String> {
        let c = self.seq().and_then(|s| s.clip(clip)).cloned().ok_or("no such clip")?;
        if !self.scannable(&c) {
            return Err("scenes are found in video clips".into());
        }
        self.close_scenes();
        let at = self.scenes_anchor(clip);
        self.scenes = Some(Scenes { clip, sens, cuts: apply == Some(true), phase: Phase::Setup, auto: apply.is_some(), at });
        self.detect_scenes(cx);
        Ok(())
    }

    pub(super) fn scenes_status(&self) -> serde_json::Value {
        match &self.scenes {
            None => serde_json::json!({"state": "idle"}),
            Some(s) => match &s.phase {
                Phase::Setup => serde_json::json!({"state": "ready"}),
                Phase::Reading(f, _) => serde_json::json!({"state": "reading", "progress": f}),
                Phase::Done(_) => serde_json::json!({"state": "found", "cuts_ms": self.scene_cuts()}),
                Phase::Failed(e) => serde_json::json!({"state": "failed", "error": e}),
            },
        }
    }
}
