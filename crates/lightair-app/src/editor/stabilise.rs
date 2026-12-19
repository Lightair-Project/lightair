//! Stabilisation in the inspector (Video tab, docs/plans/stabilisation.md): a switch that
//! studies the clip once on a thread (its progress shown, cancellable), then Strength,
//! Smoothness and Crop, which change the picture at once from the path studied. The study is
//! kept in the cache (`lightair_render::stabilise::path_file`), so switching on again, or
//! another clip of the same stretch, needs none.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lightair_render::sequence::Clip;
use lightair_render::stabilise::{self, Stabilise, StabiliseCrop};

use super::looks::with_hint;
use super::*;

/// A clip being studied.
pub(super) struct Job {
    progress: f32,
    stop: Arc<AtomicBool>,
}

/// The studies going on, and the clips that couldn't be followed (why).
#[derive(Default)]
pub(super) struct Stabilising {
    jobs: HashMap<Id, Job>,
    failed: HashMap<Id, String>,
}

/// Where a clip's stabilisation stands.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Off,
    Analysing(f32),
    Failed(String),
    /// Studied, and the crop it needs (a fraction).
    Analysed(f32),
    /// Studied, but the clip has been trimmed out past what was.
    OutOfDate,
    /// On, nothing studied yet and nothing going on (a project from elsewhere).
    Waiting,
}

const TOO_LITTLE: &str = "Too little to track in this part of the clip.";

impl EditSession {
    /// Whether `c` is a video clip stabilisation works on.
    pub(super) fn stabilisable(&self, c: &Clip) -> bool {
        c.content.is_none()
            && c.compound.is_none()
            && c.angle.is_none()
            && !c.adjustment
            && self.medium(c.media).is_some_and(|m| m.kind == MediaKind::Video && m.studio_take.is_none())
    }

    fn stab_state(&self, c: &Clip) -> State {
        let Some(s) = &c.stabilise else { return State::Off };
        if let Some(j) = self.stabilising.jobs.get(&c.id) {
            return State::Analysing(j.progress);
        }
        if let Some(why) = self.stabilising.failed.get(&c.id) {
            return State::Failed(why.clone());
        }
        if s.analysed.is_none() {
            return State::Waiting;
        }
        if !s.covers(c) {
            return State::OutOfDate;
        }
        let crop = self.medium(c.media).and_then(|m| stabilise::plan_for(c, m)).map_or(0.0, |p| p.crop());
        State::Analysed(crop)
    }

    /// Stabilisation on (studied at once, or found studied) or off.
    pub(super) fn set_stabilise(&mut self, clip: Id, on: bool, cx: &mut Context<Self>) {
        if !on {
            if let Some(j) = self.stabilising.jobs.remove(&clip) {
                j.stop.store(true, Ordering::Relaxed);
            }
            self.stabilising.failed.remove(&clip);
            self.change(
                |s| {
                    if let Some(c) = s.clip_mut(clip) {
                        c.stabilise = None;
                    }
                },
                cx,
            );
            return;
        }
        if self.seq().and_then(|s| s.clip(clip)).is_some_and(|c| c.stabilise.is_some()) {
            return;
        }
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    c.stabilise = Some(Stabilise::default());
                }
            },
            cx,
        );
        self.analyse_stabilise(clip, false, cx);
    }

    /// One of the settings changed (a new plan is worked out from the path, no new study).
    fn change_stabilise(&mut self, clip: Id, f: impl FnOnce(&mut Stabilise), cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(st) = s.clip_mut(clip).and_then(|c| c.stabilise.as_mut()) {
                    f(st);
                }
            },
            cx,
        );
    }

    /// The clip's stretch studied on a thread (or, studied before and not `fresh`, the study
    /// found in the cache).
    pub(super) fn analyse_stabilise(&mut self, clip: Id, fresh: bool, cx: &mut Context<Self>) {
        let Some(c) = self.seq().and_then(|s| s.clip(clip)).cloned() else { return };
        let Some(m) = self.medium(c.media).cloned() else { return };
        if c.stabilise.is_none() || self.stabilising.jobs.contains_key(&clip) {
            return;
        }
        self.stabilising.failed.remove(&clip);
        let range = (c.in_ms, c.out_ms);
        if !fresh && stabilise::path_file(&m, range).is_file() {
            self.take_stabilised(clip, Ok(range), cx);
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.stabilising.jobs.insert(clip, Job { progress: 0.0, stop: stop.clone() });
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // progress a per cent at a time: the inspector draws only when it moves
            let mut shown = 0u32;
            let r = stabilise::analyse(&m, range, |f| {
                let pct = (f * 100.0) as u32;
                if pct > shown {
                    shown = pct;
                    let _ = tx.send(Done::Stabilising(clip, f));
                }
                !stop.load(Ordering::Relaxed)
            });
            let r = match r {
                _ if stop.load(Ordering::Relaxed) => Err(String::new()),
                Ok(path) if path.trackable() => {
                    let file = stabilise::path_file(&m, range);
                    match path.save(&file) {
                        Ok(()) => {
                            stabilise::forget(&file);
                            Ok(range)
                        }
                        Err(e) => Err(format!("The study couldn't be kept: {e}")),
                    }
                }
                Ok(_) => Err(TOO_LITTLE.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Done::Stabilised(clip, r));
        });
        cx.notify();
    }

    pub(super) fn take_stabilising(&mut self, clip: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(j) = self.stabilising.jobs.get_mut(&clip) {
            j.progress = f;
            cx.notify();
        }
    }

    /// A study finished: the clip uses it (one undo step), or why it couldn't (an empty reason:
    /// it was stopped).
    pub(super) fn take_stabilised(&mut self, clip: Id, r: Result<(u64, u64), String>, cx: &mut Context<Self>) {
        self.stabilising.jobs.remove(&clip);
        match r {
            Ok(range) => self.change_stabilise(clip, |s| s.analysed = Some(range), cx),
            Err(why) if why.is_empty() => {}
            Err(why) => {
                self.stabilising.failed.insert(clip, why);
            }
        }
        cx.notify();
    }

    /// The Stabilise section of a video clip's Video tab.
    pub(super) fn stabilise_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        if !self.stabilisable(c) {
            return body;
        }
        let cid = c.id;
        let state = self.stab_state(c);
        let on = state != State::Off;
        // the section's rule runs under the switch too
        let title = div()
            .mt_2()
            .pt_3()
            .border_t_1()
            .border_color(tok::border())
            .flex()
            .items_center()
            .child(
                with_hint(
                    div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child("Stabilise"),
                    "Smooths out camera shake. Lightair studies the clip once, then crops in a little so the edges never show.",
                )
                .flex_1(),
            )
            .child(
                ui::switch_small("ed-stab-switch", on)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_stabilise(cid, !on, cx))),
            );
        let s = c.stabilise.unwrap_or_default();
        let settings = self.stabilise_settings(c, &s, &state, cx);
        body.child(title).child(ui::motion::reveal("ed-stab-body", 8.0, on, move || settings))
    }

    fn stabilise_settings(&self, c: &Clip, s: &Stabilise, state: &State, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let again = |id: &'static str, text: &'static str, cx: &mut Context<Self>| {
            Button::new(id).label(text).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                this.change_stabilise(cid, |s| s.analysed = None, cx);
                this.analyse_stabilise(cid, true, cx);
            }))
        };
        let dot = |colour: Hsla| div().flex_none().size(px(6.)).rounded_full().bg(colour);
        let words = |t: String| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(ui::MONO)
                .text_size(px(11.))
                .text_color(tok::text_secondary())
                .child(t)
        };
        let bar = div().flex().items_center().gap_2().min_h(px(32.)).px_2().py_1().rounded(px(6.)).bg(tok::bg_app());
        let status =
            match state {
                State::Analysing(f) => {
                    bar.child(dot(tok::accent_primary()))
                        .child(div().flex_none().text_size(px(12.)).text_color(tok::text()).child("Analysing"))
                        .child(div().flex_1().h(px(4.)).rounded_full().bg(tok::border()).child(
                            div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(f.clamp(0.0, 1.0))),
                        ))
                        .child(
                            div()
                                .flex_none()
                                .w(px(30.))
                                .flex()
                                .justify_end()
                                .font_family(ui::MONO)
                                .text_size(px(11.))
                                .text_color(tok::text_secondary())
                                .child(format!("{:.0}%", f * 100.0)),
                        )
                        .child(
                            ui::icon_button("ed-stab-cancel", "x", tok::text_secondary())
                                .tooltip(ui::tip("Stop"))
                                .on_click(cx.listener(move |this, _, _, cx| this.set_stabilise(cid, false, cx))),
                        )
                }
                State::Failed(why) => bar
                    .child(ui::icon("triangle-alert").size(px(13.)).text_color(tok::warn()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(tok::text_secondary())
                            .child(why.clone()),
                    )
                    .child(again("ed-stab-retry", "Try again", cx)),
                State::Analysed(crop) => bar
                    .child(dot(tok::ok()))
                    .child(words(if *crop > 0.0005 {
                        format!("Analysed · {:.0}% crop", crop * 100.0)
                    } else {
                        "Analysed".into()
                    }))
                    .child(again("ed-stab-again", "Analyse again", cx)),
                State::OutOfDate | State::Waiting => bar
                    .child(dot(tok::warn()))
                    .child(words(if *state == State::Waiting {
                        "Not analysed".into()
                    } else {
                        "Analysed · out of date".into()
                    }))
                    .child(again("ed-stab-again", "Analyse again", cx)),
                State::Off => bar,
            };
        let strength = self.number(
            "ed-stab-strength".into(),
            "Strength",
            s.strength * 100.0,
            format!("{:.0}%", s.strength * 100.0),
            1.0 / 6.0,
            1.0,
            Some(70.0),
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_stabilise(cid, |s| s.strength = (v / 100.0).clamp(0.0, 1.0), cx)
            }),
            cx,
        );
        let smoothness = self.number(
            "ed-stab-smooth".into(),
            "Smoothness",
            s.smoothness_ms as f32 / 1000.0,
            format!("{:.1} s", s.smoothness_ms as f32 / 1000.0),
            0.1 / 6.0,
            0.1,
            Some(0.8),
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_stabilise(cid, |s| s.smoothness_ms = (v.clamp(0.1, 3.0) * 1000.0).round() as u32, cx)
            }),
            cx,
        );
        // Auto shows what it chose
        let auto = match (state, s.crop) {
            (State::Analysed(crop), StabiliseCrop::Auto) => SharedString::from(format!("Auto · {:.0}%", crop * 100.0)),
            _ => "Auto".into(),
        };
        let kind = match s.crop {
            StabiliseCrop::Auto => 0u8,
            StabiliseCrop::Fixed(_) => 1,
            StabiliseCrop::None => 2,
        };
        let fixed_at = match s.crop {
            StabiliseCrop::Fixed(f) => f,
            _ => match state {
                State::Analysed(crop) => *crop,
                _ => 0.06,
            },
        };
        let crop_row = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(28.))
            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Crop"))
            .child(div().flex_1().min_w_0().child(self.segmented_owned(
                "ed-stab-crop".into(),
                vec![(auto, 0u8), ("Fixed".into(), 1), ("None".into(), 2)],
                kind,
                move |this, v, cx| {
                    let crop = match v {
                        0 => StabiliseCrop::Auto,
                        1 => StabiliseCrop::Fixed(fixed_at),
                        _ => StabiliseCrop::None,
                    };
                    this.change_stabilise(cid, |s| s.crop = crop, cx)
                },
                cx,
            )));
        let crop_row = with_hint(
            crop_row,
            "Auto zooms in just enough to hide the edges. Fixed keeps one zoom for the whole clip. None leaves moving edges.",
        );
        let fixed = matches!(s.crop, StabiliseCrop::Fixed(_));
        let fixed_field = self.number(
            "ed-stab-fixed".into(),
            "Zoom",
            fixed_at * 100.0,
            format!("{:.0}%", fixed_at * 100.0),
            1.0 / 6.0,
            1.0,
            None,
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_stabilise(cid, |s| s.crop = StabiliseCrop::Fixed((v / 100.0).clamp(0.0, 0.5)), cx)
            }),
            cx,
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(status)
            .child(with_hint(strength, "How much shake is taken out. 100% locks the picture as steady as it can go."))
            .child(with_hint(
                smoothness,
                "How long a movement can be before it is kept. Short keeps only small shakes smoothed out, long also evens out a walking sway.",
            ))
            .child(crop_row)
            .child(ui::motion::reveal("ed-stab-fixed-row", 8.0, fixed, move || div().child(fixed_field)))
    }

    /// One of several, as a segmented control, its names made as it's drawn ("Auto · 6%").
    fn segmented_owned(
        &self,
        id: SharedString,
        options: Vec<(SharedString, u8)>,
        current: u8,
        on: impl Fn(&mut Self, u8, &mut Context<Self>) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row =
            div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_app()).border_1().border_color(tok::border());
        for (n, (text, v)) in options.into_iter().enumerate() {
            let sel = v == current;
            row = row.child(
                div()
                    .id(SharedString::from(format!("{id}-{n}")))
                    .flex_grow(1.0)
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .when(sel, |d| {
                        d.bg(tok::bg_raised()).text_color(tok::text()).font_weight(FontWeight::MEDIUM).shadow_sm()
                    })
                    .when(!sel, |d| d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text())))
                    .child(text)
                    .on_click(cx.listener(move |this, _, _, cx| on(this, v, cx))),
            );
        }
        row
    }

    /// For the Remote API: `clip`'s stabilisation switched and set (`on`, `strength` 0–1,
    /// `smoothness_ms`, `crop`: "auto", "none" or a fraction for a fixed zoom). The clip is
    /// picked, its Video tab shown.
    pub(super) fn api_stabilise(
        &mut self,
        clip: Id,
        p: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let c = self.seq().and_then(|s| s.clip(clip)).cloned().ok_or("no such clip")?;
        if !self.stabilisable(&c) {
            return Err("only a video clip can be stabilised".into());
        }
        self.pick_only(Some(clip));
        self.tab = InspectorTab::Video;
        let on = p.get("on").and_then(serde_json::Value::as_bool).unwrap_or(true);
        self.set_stabilise(clip, on, cx);
        if !on {
            return Ok(());
        }
        let strength = p.get("strength").and_then(serde_json::Value::as_f64).map(|v| v.clamp(0.0, 1.0) as f32);
        let smooth = p.get("smoothness_ms").and_then(serde_json::Value::as_u64).map(|v| v.clamp(100, 3000) as u32);
        let crop = match p.get("crop") {
            Some(serde_json::Value::String(s)) if s == "auto" => Some(StabiliseCrop::Auto),
            Some(serde_json::Value::String(s)) if s == "none" => Some(StabiliseCrop::None),
            Some(v) => match v.as_f64() {
                Some(f) => Some(StabiliseCrop::Fixed(f.clamp(0.0, 0.5) as f32)),
                None => return Err("`crop` is \"auto\", \"none\" or a fraction (0.06: 6%)".into()),
            },
            None => None,
        };
        if strength.is_some() || smooth.is_some() || crop.is_some() {
            self.change_stabilise(
                clip,
                |s| {
                    if let Some(v) = strength {
                        s.strength = v;
                    }
                    if let Some(v) = smooth {
                        s.smoothness_ms = v;
                    }
                    if let Some(v) = crop {
                        s.crop = v;
                    }
                },
                cx,
            );
        }
        Ok(())
    }

    /// Where `clip`'s stabilisation stands, for the Remote API.
    pub(super) fn stabilise_json(&self, clip: Id) -> serde_json::Value {
        let Some(c) = self.seq().and_then(|s| s.clip(clip)) else { return serde_json::json!({"state": "none"}) };
        let (state, progress, crop, why) = match self.stab_state(c) {
            State::Off => ("off", None, None, None),
            State::Analysing(f) => ("analysing", Some(f), None, None),
            State::Failed(w) => ("failed", None, None, Some(w)),
            State::Analysed(crop) => ("analysed", None, Some(crop), None),
            State::OutOfDate => ("out_of_date", None, None, None),
            State::Waiting => ("not_analysed", None, None, None),
        };
        serde_json::json!({
            "clip": clip,
            "state": state,
            "progress": progress,
            "crop": crop,
            "why": why,
            "settings": c.stabilise,
        })
    }
}
