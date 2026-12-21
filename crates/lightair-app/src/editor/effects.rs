//! The inspector's Effects tab: the effect catalog's shader effects (the Live filter's) on a
//! clip, in order, each switched on or off, with the catalog's own controls.

use super::*;
use lightair_model::catalog::{self, Control, Pick};
use lightair_render::sequence::{Clip, ClipEffect};

/// Colours offered for effect colours (0xRRGGBB).
const COLOURS: [u32; 8] = [0xFFFFFF, 0x111111, 0xFACC15, 0xF97316, 0xF43F5E, 0xA855F7, 0x3B82F6, 0x67D3EE];

impl EditSession {
    pub(super) fn set_effects(&mut self, clip: Id, f: impl FnOnce(&mut Vec<ClipEffect>), cx: &mut Context<Self>) {
        self.change(|s| if let Some(c) = s.clip_mut(clip) { f(&mut c.effects) }, cx);
    }

    /// Effect `n` of clip `c`'s settings: the catalog's own controls (numbers keyable).
    pub(super) fn effect_controls(&self, c: &Clip, n: usize, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let Some(e) = c.effects.get(n) else { return body };
        let Some(def) = catalog::def(&e.kind) else { return body };
            let settings = serde_json::Value::Object(e.settings.clone());
            for (k, control) in def.controls.iter().enumerate() {
                let id = n * 16 + k;
                match *control {
                    Control::Slider(sl) => {
                        // keyable, as every number is
                        let _ = (id, &settings);
                        let step = ((sl.max - sl.min) / 20.0) as f32;
                        body = body.child(self.keyed(c, format!("fx.{}.{}", e.id, sl.key), sl.label, std::rc::Rc::new(move |v| sl.display(v as f64)), step, (sl.min as f32, sl.max as f32), cx));
                    }
                    Control::Choice { key, label: name, options, default } => {
                        let cur = settings.get(key).cloned().unwrap_or(default.json());
                        let mut row = div().flex().flex_wrap().gap_1().child(div().w_full().text_size(px(12.)).text_color(tok::text_secondary()).child(name));
                        for (o, (text, pick)) in options.iter().enumerate() {
                            let (pick, sel) = (*pick, pick.json() == cur);
                            row = row.child(
                                div()
                                    .id(("ed-fx-c", id * 16 + o))
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(6.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .when(sel, |d| d.bg(tok::bg_selected()))
                                    .hover(|d| d.bg(tok::bg_selected()))
                                    .child(*text)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_effects(cid, |e| if let Some(x) = e.get_mut(n) { x.settings.insert(key.into(), pick_json(pick)); }, cx)
                                    })),
                            );
                        }
                        body = body.child(row);
                    }
                    Control::Colour { key, label: name, default } => {
                        let cur = settings.get(key).and_then(lightair_model::Colour::of).unwrap_or(default);
                        let mut row = div().flex().flex_wrap().gap_1p5().items_center().child(div().w(px(76.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name));
                        for (o, c) in COLOURS.iter().enumerate() {
                            let shown = *c;
                            let c = lightair_model::Colour::rgb(shown);
                            row = row.child(
                                div()
                                    .id(("ed-fx-k", id * 16 + o))
                                    .size(px(20.))
                                    .rounded(px(5.))
                                    .border_2()
                                    .border_color(if c == cur { tok::accent_primary() } else { tok::border() })
                                    .bg(rgb(shown))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_effects(cid, |e| if let Some(x) = e.get_mut(n) { x.settings.insert(key.into(), c.value()); }, cx)
                                    })),
                            );
                        }
                        body = body.child(row);
                    }
                    // a preset grid by group, as Live's (the Studio grade's looks)
                    Control::Presets { key, label: name, set, default } => {
                        let current = settings.get(key).and_then(serde_json::Value::as_str).unwrap_or(default).to_string();
                        body = body.child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(name));
                        let groups = crate::camera_studio::presets(set);
                        let many = groups.iter().filter(|(g, _)| !g.is_empty()).count() > 1;
                        let mut t = 0;
                        for (group, names) in groups {
                            if !group.is_empty() && many {
                                body = body.child(div().pt_1().text_size(px(10.)).text_color(tok::text_tertiary()).child(group.to_uppercase()));
                            }
                            let mut grid = div().grid().grid_cols(3).gap_1();
                            for p in names {
                                let selected = *p == current;
                                let value = p.clone();
                                t += 1;
                                grid = grid.child(
                                    div()
                                        .id(SharedString::from(format!("ed-fx-p-{id}-{t}")))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .h(px(28.))
                                        .px_1()
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(if selected { tok::text() } else { tok::border() })
                                        .bg(if selected { tok::bg_selected() } else { tok::bg_app() })
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(if selected { tok::text() } else { tok::text_secondary() })
                                        .child(div().min_w_0().truncate().child(p.clone()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let v = value.clone();
                                            this.set_effects(cid, |e| if let Some(x) = e.get_mut(n) { x.settings.insert(key.into(), serde_json::json!(v)); }, cx)
                                        })),
                                );
                            }
                            body = body.child(grid);
                        }
                    }
                    Control::Switch { key, label: name, default } => {
                        let cur = settings.get(key).and_then(serde_json::Value::as_bool).unwrap_or(default);
                        body = body.child(div().flex().items_center().gap_2().child(div().w(px(76.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name)).child(
                            self.chips_dyn(("ed-fx-w", id), &[("Off", false), ("On", true)], cur, move |this, v, cx| {
                                this.set_effects(cid, |e| if let Some(x) = e.get_mut(n) { x.settings.insert(key.into(), serde_json::json!(v)); }, cx)
                            }, cx),
                        ));
                    }
                    _ => {}
                }
            }
        body
    }

    pub(super) fn chips_dyn<T: Copy + PartialEq + 'static>(&self, id: (&'static str, usize), options: &[(&'static str, T)], current: T, on: impl Fn(&mut Self, T, &mut Context<Self>) + Copy + 'static, cx: &mut Context<Self>) -> Div {
        self.segmented(SharedString::from(format!("{}-{}", id.0, id.1)), options, current, on, cx)
    }
}


fn pick_json(p: Pick) -> serde_json::Value {
    p.json()
}

impl EditSession {
    /// For the screenshot hook: the first clip through two effects with a hidden area, a
    /// sticker over it, the clip selected on the Effects tab.
    pub fn hook_more(&mut self, cx: &mut Context<Self>) {
        let Some(first) = self.seq().and_then(|s| s.tracks.iter().find(|t| t.kind == TrackKind::Video)).and_then(|t| t.clips.first()).map(|c| c.id) else { return };
        let k = self.seq().map_or(1.0, |s| s.size.1 as f32 / 1080.0);
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(first) {
                    for kind in ["fx.vhs", "fx.vignette"] {
                        if let Some(d) = catalog::def(kind) {
                            c.effects.push(ClipEffect::new(kind, d.defaults()));
                        }
                    }
                    c.hidden = vec![(0.62, 0.62, 0.3, 0.3)];
                    c.fade_in_ms = 800;
                }
                let style = lightair_render::sequence::TextStyle {
                    text: "🚀".into(),
                    size: 220.0 * k,
                    color: 0xFFFFFF,
                    bold: false,
                    align: 1,
                    background: None,
                    outline: Some(0xFFFFFF),
                    width: 1920.0 * k,
                    font: None,
                };
                let id = s.place_content(lightair_render::sequence::Content::Text(style), 1_000, 4_000);
                if let Some(c) = s.clip_mut(id) {
                    c.transform = Transform { x: -560.0 * k, y: -260.0 * k, ..Transform::default() };
                }
            },
            cx,
        );
        self.pick_only(Some(first));
        self.tab = InspectorTab::Effects;
        self.seek(2_000, cx);
    }
}
