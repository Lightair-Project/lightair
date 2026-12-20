//! Sharpen and Denoise in the inspector's Adjust tab (docs/plans/editor-colour-fx.md, E2-24 and
//! E2-25). Each is a clip effect (`fx.sharpen`, `fx.denoise`: lightair-core's `fx` module) kept
//! with the clip's effects, switched on and off here, its numbers keyable like the grade's.

use std::rc::Rc;

use lightair_render::sequence::{Clip, ClipEffect};

use super::super::looks::label_hint;
use super::super::*;
use crate::ui::tok;

/// An effect's settings with their defaults, as `lightair_render::fx` reads them.
fn defaults(kind: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    let name = kind.strip_prefix("fx.").unwrap_or(kind);
    for u in lightair_render::fx::uniforms(name) {
        m.insert(u.name, serde_json::json!(u.default[0]));
    }
    m
}

fn effect_of<'a>(c: &'a Clip, kind: &str) -> Option<&'a ClipEffect> {
    c.effects.iter().find(|e| e.kind == kind)
}

impl EditSession {
    /// Switches `kind` on (made with its defaults the first time) or off (its numbers kept).
    pub(in crate::editor) fn set_detail_fx(&mut self, clip: Id, kind: &'static str, on: bool, cx: &mut Context<Self>) {
        self.change(
            |s| {
                let Some(c) = s.clip_mut(clip) else { return };
                match c.effects.iter_mut().find(|e| e.kind == kind) {
                    Some(e) => e.on = on,
                    None if on => c.effects.push(ClipEffect::new(kind, defaults(kind))),
                    None => {}
                }
            },
            cx,
        );
    }

    fn set_detail_setting(&mut self, clip: Id, kind: &'static str, key: &'static str, v: f64, cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(e) = s.clip_mut(clip).and_then(|c| c.effects.iter_mut().find(|e| e.kind == kind)) {
                    e.settings.insert(key.into(), serde_json::json!(v));
                }
            },
            cx,
        );
    }

    /// A section's On switch and its title.
    fn detail_head(&self, c: &Clip, kind: &'static str, title: &'static str, tip: &'static str, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let on = effect_of(c, kind).is_some_and(|e| e.on);
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(label_hint(title, tip))
            .child(self.segmented(
                SharedString::from(format!("ed-{kind}-on")),
                &[("Off", false), ("On", true)],
                on,
                move |this, v, cx| this.set_detail_fx(cid, kind, v, cx),
                cx,
            ))
    }

    /// One of the effect's off-or-on settings.
    fn detail_switch(&self, c: &Clip, kind: &'static str, key: &'static str, name: &'static str, tip: &'static str, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let on = effect_of(c, kind).and_then(|e| e.settings.get(key)).and_then(serde_json::Value::as_f64).is_some_and(|v| v > 0.5);
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
            .child(div().flex_1().child(self.segmented(
                SharedString::from(format!("ed-{kind}-{key}")),
                &[("Off", false), ("On", true)],
                on,
                move |this, v, cx| this.set_detail_setting(cid, kind, key, if v { 1.0 } else { 0.0 }, cx),
                cx,
            )))
            .child(crate::ui::info(SharedString::from(format!("hint-{tip}")), tip))
    }

    /// Sets the preview's compare from the row (a viewing aid: never saved, never exported), and
    /// draws the frame again.
    fn apply_compare(&mut self, clip: Id, cx: &mut Context<Self>) {
        let (mode, off) = self.grade_ui.compare.get();
        lightair_render::seqrender::set_compare((mode > 0).then_some(lightair_render::seqrender::Compare {
            clip,
            split: (50 + off) as f32 / 100.0,
            whole: mode == 2,
        }));
        let t = self.playhead;
        self.seek(t, cx);
    }

    /// Compare: the picture with and without Sharpen and Denoise, on the stage.
    fn compare_row(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let (mode, off) = self.grade_ui.compare.get();
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Compare"))
                .child(div().flex_1().child(self.segmented(
                    "ed-detail-compare".into(),
                    &[("Off", 0u8), ("Split", 1), ("Before", 2)],
                    mode,
                    move |this, v, cx| {
                        let (_, off) = this.grade_ui.compare.get();
                        this.grade_ui.compare.set((v, off));
                        this.apply_compare(cid, cx)
                    },
                    cx,
                )))
                .child(crate::ui::info(
                    "hint-detail-compare",
                    "Shows the picture on the stage without Sharpen and Denoise: on the left of a line (Split), or all of it (Before). Only for looking: it isn't saved or exported.",
                )),
        );
        if mode == 1 {
            let apply: crate::number_field::Apply<Self> = Rc::new(move |this, shown, cx| {
                let (m, _) = this.grade_ui.compare.get();
                this.grade_ui.compare.set((m, shown.clamp(5.0, 95.0).round() as i32 - 50));
                this.apply_compare(cid, cx)
            });
            body = body.child(self.number("ed-detail-split".into(), "Split at", (50 + off) as f32, format!("{}", 50 + off), 1.0, 0.0, Some(50.0), apply, cx));
        }
        body
    }

    pub(in crate::editor) fn sharpen_section(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let kind = "fx.sharpen";
        body = body.child(self.detail_head(c, kind, "SHARPEN", "Brings out edges with an unsharp mask on brightness.", cx));
        if let Some(e) = effect_of(c, kind).filter(|e| e.on) {
            let k = |s: &str| format!("fx.{}.{s}", e.id);
            body = body
                .child(self.keyed(c, k("amount"), "Amount", Rc::new(|v| format!("{:.0}", v * 100.0)), 0.05, (0.0, 2.0), cx))
                .child(self.keyed(c, k("radius"), "Radius", Rc::new(|v| format!("{v:.1}")), 0.1, (0.3, 4.0), cx))
                .child(self.detail_switch(c, kind, "only_edges", "Only edges", "Keeps smooth areas such as skin and sky from getting grainy.", cx));
            if !effect_of(c, "fx.denoise").is_some_and(|d| d.on) {
                body = self.compare_row(c, body, cx);
            }
        }
        body
    }

    pub(in crate::editor) fn denoise_section(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let kind = "fx.denoise";
        body = body.child(self.detail_head(c, kind, "DENOISE", "Smooths the grain and colour speckle of a noisy picture.", cx));
        if let Some(e) = effect_of(c, kind).filter(|e| e.on) {
            let k = |s: &str| format!("fx.{}.{s}", e.id);
            let pct: Rc<dyn Fn(f32) -> String> = Rc::new(|v| format!("{:.0}", v * 100.0));
            body = body
                .child(self.keyed(c, k("strength"), "Strength", pct.clone(), 0.05, (0.0, 1.0), cx))
                .child(self.keyed(c, k("keep_detail"), "Keep detail", pct.clone(), 0.05, (0.0, 1.0), cx))
                .child(self.keyed(c, k("colour"), "Colour noise", pct, 0.05, (0.0, 1.0), cx))
                .child(self.detail_switch(c, kind, "over_time", "Over time", "Compares neighbouring frames, which removes more noise from still shots. Moving subjects keep their detail.", cx));
            body = self.compare_row(c, body, cx);
        }
        body
    }
}

/// The remote API's `sharpen` / `denoise` on a clip: null switches it off; an object switches it
/// on (unless `on` is false) with the numbers given (`amount`, `radius`, `only_edges`;
/// `strength`, `keep_detail`, `colour`, `over_time`).
pub(in crate::editor) fn apply_detail_fx(c: &mut Clip, name: &str, v: &serde_json::Value) {
    let kind = format!("fx.{name}");
    let obj = v.as_object();
    let on = obj.map(|o| o.get("on").and_then(serde_json::Value::as_bool).unwrap_or(true)).unwrap_or(false);
    let at = match c.effects.iter().position(|e| e.kind == kind) {
        Some(i) => i,
        None if on => {
            c.effects.push(ClipEffect::new(kind.clone(), defaults(&kind)));
            c.effects.len() - 1
        }
        None => return,
    };
    let e = &mut c.effects[at];
    e.on = on;
    for (k, x) in obj.into_iter().flatten() {
        let n = x.as_f64().or_else(|| x.as_bool().map(|b| if b { 1.0 } else { 0.0 }));
        if let (true, Some(n)) = (e.settings.contains_key(k), n) {
            e.settings.insert(k.clone(), serde_json::json!(n));
        }
    }
}
