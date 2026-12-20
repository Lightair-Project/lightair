//! "Limit to" in the inspector's Adjust tab (docs/plans/editor-colour-fx.md, E2-17 and E2-18):
//! the grade below touches everything, only a colour range (hue, saturation and brightness
//! windows), or only the inside of one of the clip's masks. `Grade::limit` in lightair-core.

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use lightair_render::grade::{Grade, Limit};
use lightair_render::sequence::{Clip, Mask, MaskShape};

use super::super::looks::label_hint;
use super::super::*;
use crate::ui::tok;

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

    /// A number of the range (an index into its six numbers), as a field.
    fn range_number(&self, c: &Clip, n: usize, name: &'static str, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let Some(Limit::Range { hue, sat, lum, .. }) = c.grade.as_ref().map(|g| &g.limit) else { return div() };
        let v = [hue.0, hue.1, sat.0, sat.1, lum.0, lum.1][n];
        let apply: crate::number_field::Apply<Self> = Rc::new(move |this, shown, cx| {
            let v = (shown / 100.0).clamp(0.0, 1.0);
            this.set_limit(
                cid,
                |l, _| {
                    if let Limit::Range { hue, sat, lum, .. } = l {
                        match n {
                            0 => hue.0 = v,
                            1 => hue.1 = v,
                            2 => sat.0 = v,
                            3 => sat.1 = v,
                            4 => lum.0 = v,
                            _ => lum.1 = v,
                        }
                    }
                },
                cx,
            )
        });
        self.number(SharedString::from(format!("ed-limit-{n}")), name, v * 100.0, format!("{:.0}", v * 100.0), 1.0, 0.0, None, apply, cx)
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
                            .child(starts),
                    )
                    .child(self.range_number(c, 0, "Hue from", cx))
                    .child(self.range_number(c, 1, "Hue to", cx))
                    .child(self.range_number(c, 2, "Saturation from", cx))
                    .child(self.range_number(c, 3, "Saturation to", cx))
                    .child(self.range_number(c, 4, "Brightness from", cx))
                    .child(self.range_number(c, 5, "Brightness to", cx))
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
