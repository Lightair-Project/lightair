//! "Limit to" in the inspector's Adjust tab (docs/plans/editor-colour-fx.md, E2-17 and E2-18):
//! the grade below touches everything, only a colour range (hue, saturation and brightness
//! windows), or only the inside of one of the clip's masks. `Grade::limit` in lightair-core.

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use lightair_render::grade::{Grade, Limit};
use lightair_render::sequence::{Clip, Mask, MaskShape};

use super::super::looks::label_hint;
use super::super::*;
use crate::ui::tok;

/// A range slider's state: its clip, the value it shows (as the slider holds it), whether it's
/// being dragged, and what it listens for.
pub(in crate::editor) struct RangeSlider {
    clip: Id,
    state: Entity<SliderState>,
    value: (f32, f32),
    dragging: bool,
    _events: Subscription,
}

/// The hue window a slider's two ends make (the slider shows it unrolled).
fn wrap_hue(a: f32, b: f32) -> (f32, f32) {
    if b - a >= 1.0 {
        return (0.0, 1.0);
    }
    let lo = if a.abs() < 1e-4 { 0.0 } else { a.rem_euclid(1.0) };
    let hi = if (b - 1.0).abs() < 1e-4 { 1.0 } else { b.rem_euclid(1.0) };
    (lo, hi)
}

/// Colours to start a range from: what they're called and their colour (0xRRGGBB).
const STARTS: [(&str, u32); 6] = [
    ("Skin", 0xD9A07A),
    ("Sky", 0x5B9BD5),
    ("Foliage", 0x4C9A2A),
    ("Red", 0xE02020),
    ("Yellow", 0xF0D020),
    ("Blue", 0x2040E0),
];

fn mask_name(c: &Clip, id: Id) -> String {
    match c.masks.iter().position(|m| m.id == id) {
        Some(i) => format!("Mask {} · {}", i + 1, shape_name(&c.masks[i])),
        None => "Pick a mask".into(),
    }
}

fn shape_name(m: &Mask) -> &'static str {
    match m.shape {
        MaskShape::Rectangle { .. } => "Rectangle",
        MaskShape::Ellipse => "Ellipse",
        MaskShape::Path { .. } => "Drawn",
    }
}

impl EditSession {
    /// Changes the clip's limit (the grade made if it isn't there, dropped when nothing's left).
    fn set_limit(&mut self, clip: Id, f: impl FnOnce(&mut Limit, &mut Clip), cx: &mut Context<Self>) {
        self.change(
            |s| {
                let Some(c) = s.clip_mut(clip) else { return };
                let mut limit = c.grade.as_ref().map(|g| g.limit.clone()).unwrap_or_default();
                f(&mut limit, c);
                let g = c.grade.get_or_insert_with(Grade::default);
                g.limit = limit;
                if g.is_none() {
                    c.grade = None;
                }
            },
            cx,
        );
    }

    /// One of the range's three windows (0 hue, 1 saturation, 2 brightness) as a slider with two
    /// handles over its colours, what's outside dimmed. The hue window goes round through red, so
    /// its slider shows it unrolled (a window past red starts below 0).
    fn range_row(&self, c: &Clip, which: usize, name: &'static str, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let Some(Limit::Range { hue, sat, lum, .. }) = c.grade.as_ref().map(|g| &g.limit) else { return div() };
        let (lo, hi) = match which {
            0 if hue.0 <= hue.1 => *hue,
            0 => (hue.0 - 1.0, hue.1),
            1 => *sat,
            _ => *lum,
        };
        let (min, max) = if which == 0 { (-0.25, 1.25) } else { (0.0, 1.0) };
        let centre_hue = ((hue.0 + if hue.0 <= hue.1 { hue.1 } else { hue.1 + 1.0 }) / 2.0).rem_euclid(1.0);
        {
            let mut map = self.grade_ui.limit_sliders.borrow_mut();
            let stale = map.get(&which).is_none_or(|s| {
                s.clip != cid || (!s.dragging && ((s.value.0 - lo).abs() > 1e-4 || (s.value.1 - hi).abs() > 1e-4))
            });
            if stale {
                let state = cx.new(|_| SliderState::new().min(min).max(max).step(0.005).default_value((lo, hi)));
                let events = cx.subscribe(&state, move |this, _, ev: &SliderEvent, cx| {
                    let (v, release) = match ev {
                        SliderEvent::Change(v) => (*v, false),
                        SliderEvent::Release(v) => (*v, true),
                    };
                    let (a, b) = (v.start(), v.end());
                    let first = {
                        let mut m = this.grade_ui.limit_sliders.borrow_mut();
                        let Some(s) = m.get_mut(&which) else { return };
                        let first = !s.dragging;
                        s.dragging = !release;
                        s.value = (a, b);
                        first
                    };
                    if first {
                        crate::number_field::Host::begin_gesture(this, cx);
                    }
                    this.set_limit(
                        cid,
                        |l, _| {
                            if let Limit::Range { hue, sat, lum, .. } = l {
                                match which {
                                    0 => *hue = wrap_hue(a, b),
                                    1 => *sat = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0)),
                                    _ => *lum = (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0)),
                                }
                            }
                        },
                        cx,
                    );
                    if release {
                        crate::number_field::Host::end_gesture(this, cx);
                    }
                });
                map.insert(which, RangeSlider { clip: cid, state, value: (lo, hi), dragging: false, _events: events });
            }
        }
        let slider = Slider::new(&self.grade_ui.limit_sliders.borrow()[&which].state);
        let (lo_f, hi_f) = ((lo - min) / (max - min), (hi - min) / (max - min));
        let strip = canvas(
            |_, _, _| (),
            move |b, _, window, _| {
                let (x0, y0) = (f32::from(b.origin.x), f32::from(b.origin.y));
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                let n = 48;
                for i in 0..n {
                    let t = i as f32 / n as f32;
                    let c: Hsla = match which {
                        0 => hsla((min + t * (max - min)).rem_euclid(1.0), 0.8, 0.5, 1.0),
                        1 => hsla(centre_hue, t, 0.5 + 0.2 * (1.0 - t), 1.0),
                        _ => hsla(0.0, 0.0, t, 1.0),
                    };
                    let inside = t + 0.5 / n as f32 >= lo_f && t + 0.5 / n as f32 <= hi_f;
                    window.paint_quad(fill(
                        Bounds::new(point(px(x0 + t * w), px(y0)), size(px(w / n as f32 + 0.5), px(h))),
                        if inside { c } else { c.opacity(0.28) },
                    ));
                }
            },
        )
        .w_full()
        .h(px(6.));
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(72.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
            .child(div().flex_1().min_w_0().flex().flex_col().gap_1().child(slider).child(strip))
    }

    fn limit_switch(&self, id: &'static str, name: &'static str, on: bool, set: impl Fn(&mut Limit, bool) + Copy + 'static, cid: Id, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
            .child(div().flex_1().child(self.segmented(
                id.into(),
                &[("Off", false), ("On", true)],
                on,
                move |this, v, cx| this.set_limit(cid, |l, _| set(l, v), cx),
                cx,
            )))
    }

    pub(in crate::editor) fn limit_section(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let limit = c.grade.as_ref().map(|g| g.limit.clone()).unwrap_or_default();
        let kind = match limit {
            Limit::None => 0,
            Limit::Range { .. } => 1,
            Limit::Mask { .. } => 2,
        };
        body = body
            .child(label_hint("LIMIT TO", "Everything below touches only what's picked: a colour range, or the inside of a mask. The rest of the picture is left as it is."))
            .child(self.segmented(
                "ed-limit-kind".into(),
                &[("Everything", 0), ("Colour range", 1), ("Mask", 2)],
                kind,
                move |this, v, cx| {
                    this.set_limit(
                        cid,
                        |l, c| {
                            *l = match v {
                                1 if !matches!(l, Limit::Range { .. }) => Limit::around([0.85, 0.63, 0.48]),
                                2 if !matches!(l, Limit::Mask { .. }) => {
                                    c.masks.first().map_or(Limit::None, |m| Limit::Mask { mask: m.id, invert: false, show: false })
                                }
                                0 => Limit::None,
                                _ => l.clone(),
                            }
                        },
                        cx,
                    )
                },
                cx,
            ));
        match &limit {
            Limit::Range { soft, invert, show, .. } => {
                let (soft, invert, show) = (*soft, *invert, *show);
                let mut starts = div().flex().gap_1p5().items_center();
                for (n, (name, col)) in STARTS.into_iter().enumerate() {
                    starts = starts.child(
                        div()
                            .id(("ed-limit-start", n))
                            .size(px(22.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(tok::border())
                            .bg(rgb(col))
                            .cursor_pointer()
                            .tooltip(ui::tip(name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let c = [(col >> 16) as f32 / 255.0, ((col >> 8) & 255) as f32 / 255.0, (col & 255) as f32 / 255.0];
                                this.set_limit(cid, |l, _| *l = Limit::around(c), cx)
                            })),
                    );
                }
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Start from"))
                            .child(starts)
                            .child(
                                super::pick::button("ed-limit-pick", "Pick a colour: click it in the picture on the stage. It reads what's shown there, so pick before grading.")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pick_from_stage(cx, move |this, picked, cx| {
                                            if let Some(p) = picked {
                                                let c = super::pick::unit_of(p);
                                                this.set_limit(
                                                    cid,
                                                    |l, _| {
                                                        // (its softness and Invert kept)
                                                        let (soft, invert) = match l {
                                                            Limit::Range { soft, invert, .. } => (*soft, *invert),
                                                            _ => (0.3, false),
                                                        };
                                                        *l = Limit::around(c);
                                                        if let Limit::Range { soft: s, invert: i, .. } = l {
                                                            *s = soft;
                                                            *i = invert;
                                                        }
                                                    },
                                                    cx,
                                                )
                                            }
                                        })
                                    })),
                            ),
                    )
                    .child(self.range_row(c, 0, "Hue", cx))
                    .child(self.range_row(c, 1, "Saturation", cx))
                    .child(self.range_row(c, 2, "Brightness", cx))
                    .child({
                        let apply: crate::number_field::Apply<Self> = Rc::new(move |this, shown, cx| {
                            let v = (shown / 100.0).clamp(0.0, 1.0);
                            this.set_limit(cid, |l, _| if let Limit::Range { soft, .. } = l { *soft = v }, cx)
                        });
                        self.number("ed-limit-soft".into(), "Softness", soft * 100.0, format!("{:.0}", soft * 100.0), 1.0, 0.0, None, apply, cx)
                    })
                    .child(self.limit_switch("ed-limit-show", "Show matte", show, |l, v| if let Limit::Range { show, .. } = l { *show = v }, cid, cx))
                    .child(self.limit_switch("ed-limit-inv", "Invert", invert, |l, v| if let Limit::Range { invert, .. } = l { *invert = v }, cid, cx));
            }
            Limit::Mask { mask, invert, show } => {
                let (mask, invert, show) = (*mask, *invert, *show);
                let me = cx.entity().downgrade();
                let list: Vec<(Id, String)> = c.masks.iter().map(|m| (m.id, mask_name(c, m.id))).collect();
                let picker = Button::new("ed-limit-mask").label(mask_name(c, mask)).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                    move |mut menu, _, _| {
                        for (id, name) in list.clone() {
                            let me = me.clone();
                            menu = menu.item(PopupMenuItem::new(name).checked(id == mask).on_click(move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| this.set_limit(cid, |l, _| if let Limit::Mask { mask, .. } = l { *mask = id }, cx));
                            }));
                        }
                        menu
                    },
                );
                body = body.child(picker);
                if c.masks.iter().any(|m| m.id == mask) {
                    body = body.child(self.keyed(c, format!("mask.{mask}.feather"), "Feather", Rc::new(|v| format!("{:.0}", v * 100.0)), 0.01, (0.0, 0.5), cx));
                }
                body = body
                    .child(self.limit_switch("ed-limit-show", "Show matte", show, |l, v| if let Limit::Mask { show, .. } = l { *show = v }, cid, cx))
                    .child(self.limit_switch("ed-limit-inv", "Invert", invert, |l, v| if let Limit::Mask { invert, .. } = l { *invert = v }, cid, cx))
                    .child(
                        Button::new("ed-limit-add-mask")
                            .label("Add mask")
                            .icon(ui::icon("plus"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_limit(
                                    cid,
                                    |l, c| {
                                        let m = Mask::new(MaskShape::Ellipse);
                                        *l = Limit::Mask { mask: m.id, invert: false, show: false };
                                        c.masks.push(m);
                                    },
                                    cx,
                                )
                            })),
                    );
            }
            Limit::None => {}
        }
        body
    }
}
