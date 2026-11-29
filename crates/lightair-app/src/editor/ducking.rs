//! Ducking (docs/plans/editor-parity.md, D5): music (clips marked "Turned down" under voices)
//! goes down by a fixed amount while someone speaks, as broadcast mixes do. The canvas's
//! settings are in the Mixer's Ducking strip (on or off, how far down, and how speech is found
//! and followed); the curve, worked out on a thread after each change, is drawn on the ducked
//! clips; "Write as volume keys" turns it into a clip's own keys, to fix by hand.

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_render::duck::DuckCurve;
use lightair_render::sequence::{Clip, Ducking};

use super::{Done, EditSession};
use crate::ui::{self, tok};

/// The curve worked out for the canvas, and whether it's being worked out again.
#[derive(Default)]
pub(super) struct DuckState {
    /// The curve (none: nothing ducks), and the revision it was made for.
    pub(super) curve: Option<DuckCurve>,
    pub(super) made_for: u64,
    /// The canvas it's for.
    canvas: Option<lightair_model::Id>,
    busy: bool,
    /// A change came while it was busy: once more after.
    again: bool,
}

impl EditSession {
    /// The ducking curve worked out again, on a thread (once at a time).
    pub(super) fn want_duck_curve(&mut self) {
        if self.duck.busy {
            self.duck.again = true;
            return;
        }
        let Some(o) = self.owned() else { return };
        self.duck.canvas = Some(self.canvas);
        // nothing marked, or ducking off: no curve, at once
        if !o.seq.ducking.on || !o.seq.tracks.iter().flat_map(|t| t.clips.iter()).any(|c| c.duck) {
            self.duck.curve = None;
            self.duck.made_for = self.revision;
            return;
        }
        self.duck.busy = true;
        let (tx, rev) = (self.tx.clone(), self.revision);
        std::thread::spawn(move || {
            let curve = lightair_render::duck::curve(o.view());
            let _ = tx.send(Done::Ducked(rev, curve));
        });
    }

    /// Another canvas shown: its curve.
    pub(super) fn duck_for_canvas(&mut self) {
        if self.duck.canvas != Some(self.canvas) && !self.duck.busy {
            self.duck.curve = None;
            self.want_duck_curve();
        }
    }

    pub(super) fn take_duck_curve(&mut self, rev: u64, curve: Option<DuckCurve>, cx: &mut Context<Self>) {
        self.duck.busy = false;
        self.duck.curve = curve;
        self.duck.made_for = rev;
        if std::mem::take(&mut self.duck.again) || rev != self.revision {
            self.want_duck_curve();
        }
        cx.notify();
    }

    fn set_ducking(&mut self, f: impl FnOnce(&mut Ducking), cx: &mut Context<Self>) {
        self.change(|s| f(&mut s.ducking), cx);
    }

    /// The Mixer's Ducking strip.
    pub(super) fn ducking_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(seq) = self.seq() else { return div().into_any_element() };
        let d = seq.ducking;
        let marked = seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.duck).count();
        let field = |key: &'static str,
                     name: &'static str,
                     value: f32,
                     text: String,
                     step: f32,
                     reset: f32,
                     set: fn(&mut Ducking, f32),
                     cx: &mut Context<Self>| {
            let f = crate::number_field::Field {
                key: SharedString::from(key),
                label: div().text_size(px(11.)).text_color(tok::text_secondary()).child(name).into_any_element(),
                value,
                text,
                step,
                snap: step,
                reset: Some(reset),
                apply: Rc::new(move |this: &mut Self, v, cx| this.set_ducking(|d| set(d, v), cx)),
            };
            div().px_2().py_1().rounded(px(6.)).bg(tok::bg_app()).child(crate::number_field::field(
                &self.number_fields,
                f,
                cx,
            ))
        };
        let clips = |n: usize| if n == 1 { "1 clip".to_string() } else { format!("{n} clips") };
        let def = Ducking::default();
        let status = match (d.on, marked, &self.duck.curve) {
            (_, 0, _) => "No clip is turned down: mark music “Turned down” under voices in its Audio tab.".to_string(),
            (false, _, _) => format!("Off for this canvas ({} marked).", clips(marked)),
            (true, _, Some(c)) => {
                let down = c.points.windows(2).filter(|w| w[0].1 > -0.01 && w[1].1 < -0.01).count();
                let times = match down {
                    1 => "once".to_string(),
                    2 => "twice".to_string(),
                    n => format!("{n} times"),
                };
                format!(
                    "{} turned down; voices bring {} down {times}.",
                    clips(marked),
                    if marked == 1 { "it" } else { "them" }
                )
            }
            (true, _, None) if self.duck.busy => "Listening for voices…".to_string(),
            (true, _, None) => format!("{} marked, but no voice was heard to duck under.", clips(marked)),
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(200.))
            .h_full()
            .rounded(px(8.))
            .border_1()
            .border_color(tok::border())
            .bg(tok::bg_raised())
            .child(
                div()
                    .h(px(32.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(tok::border())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Ducking"),
            )
            .child(
                div()
                    .id("ed-ducking")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .flex_1()
                    .overflow_y_scroll()
                    .child(self.chips(
                        "ed-duck-on",
                        &[("On", true), ("Off", false)],
                        d.on,
                        |this, v, cx| this.set_ducking(|d| d.on = v, cx),
                        cx,
                    ))
                    .child(field(
                        "ed-duck-amount",
                        "Down by",
                        d.amount_db,
                        format!("{:.0} dB", d.amount_db),
                        1.0,
                        def.amount_db,
                        |d, v| d.amount_db = v.clamp(1.0, 40.0),
                        cx,
                    ))
                    .child(
                        div()
                            .pt_1()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tok::text_tertiary())
                            .child("Hearing voices"),
                    )
                    .child(field(
                        "ed-duck-threshold",
                        "Above",
                        d.threshold_db,
                        format!("{:.0} dB", d.threshold_db),
                        1.0,
                        def.threshold_db,
                        |d, v| d.threshold_db = v.clamp(-80.0, -6.0),
                        cx,
                    ))
                    .child(field(
                        "ed-duck-attack",
                        "Down over",
                        d.attack_ms,
                        format!("{:.0} ms", d.attack_ms),
                        10.0,
                        def.attack_ms,
                        |d, v| d.attack_ms = v.clamp(0.0, 2_000.0),
                        cx,
                    ))
                    .child(field(
                        "ed-duck-hold",
                        "Held for",
                        d.hold_ms,
                        format!("{:.0} ms", d.hold_ms),
                        10.0,
                        def.hold_ms,
                        |d, v| d.hold_ms = v.clamp(0.0, 5_000.0),
                        cx,
                    ))
                    .child(field(
                        "ed-duck-release",
                        "Up over",
                        d.release_ms,
                        format!("{:.0} ms", d.release_ms),
                        10.0,
                        def.release_ms,
                        |d, v| d.release_ms = v.clamp(0.0, 5_000.0),
                        cx,
                    ))
                    .child(div().text_size(px(11.)).line_height(px(15.)).text_color(tok::text_tertiary()).child(status))
                    .when(!d.is_default(), |el| {
                        el.child(
                            Button::new("ed-duck-reset")
                                .label("As it was")
                                .icon(ui::icon("rotate-ccw"))
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_ducking(|d| *d = Ducking { on: d.on, ..Ducking::default() }, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// In a ducked clip's Audio tab: how far it goes down, and its curve written as keys.
    pub(super) fn duck_note(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        if !c.duck {
            return body
                .child(super::looks::hint("Music: turned down while the other clips' sound plays, back up after."));
        }
        let d = self.seq().map(|s| s.ducking).unwrap_or_default();
        let cid = c.id;
        let has_curve = self.duck.curve.is_some();
        let text = if d.on {
            format!("Down {:.0} dB under voices", d.amount_db)
        } else {
            "Ducking is off for this canvas".to_string()
        };
        body.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(super::looks::line(text))
                .child(super::looks::hint("How far and how fast: the Mixer's Ducking strip.")),
        )
        .when(has_curve && d.on, |b| {
            b.child(
                div().flex().child(
                    Button::new("ed-duck-keys")
                        .label("Write as volume keys")
                        .icon(ui::icon("diamond"))
                        .xsmall()
                        .outline()
                        .tooltip("The curve as this clip's own volume keys, to fix by hand (it's no longer ducked)")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut ok = false;
                            this.change(|s| ok = s.duck_as_keys(cid), cx);
                            if !ok {
                                this.note = Some("Nothing ducks this clip yet.".into());
                                cx.notify();
                            }
                        })),
                ),
            )
        })
    }

    /// Over a ducked clip on the timeline: the curve (0 dB at the top, down as far as it goes).
    pub(super) fn duck_line(&self, c: &Clip, left: f32, width: f32, height: f32) -> Option<AnyElement> {
        if !c.duck {
            return None;
        }
        let curve = self.duck.curve.as_ref()?;
        let amount = self.seq().map_or(12.0, |s| s.ducking.amount_db).max(1.0);
        let pps = self.pps();
        let (from, to) = ((-left).max(0.0), width.min(4000.0 - left));
        let mut pts: Vec<(f32, f32)> = Vec::new();
        let mut x = (from / 2.0).floor() * 2.0;
        while x <= to {
            let t = c.start_ms as f64 + (x / pps * 1000.0) as f64;
            let db = curve.db_at(t);
            pts.push((x, 4.0 + (-db / amount).clamp(0.0, 1.0) * (height * 0.55)));
            x += 2.0;
        }
        if pts.iter().all(|p| (p.1 - 4.0).abs() < 0.5) {
            return None;
        }
        Some(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let mut p = gpui_kit::PathBuilder::stroke(px(1.5));
                    let at = |q: (f32, f32)| point(b.origin.x + px(q.0), b.origin.y + px(q.1));
                    p.move_to(at(pts[0]));
                    for q in pts.iter().skip(1) {
                        p.line_to(at(*q));
                    }
                    if let Ok(path) = p.build() {
                        window.paint_path(path, rgb(0xFBBF24));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(width))
            .h(px(height))
            .into_any_element(),
        )
    }
}
