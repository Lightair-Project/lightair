//! How a picture joins the ones under it (docs/plans/editor-parity.md, phase E): its blend
//! mode, a chroma or luma key, and masks (a rectangle, an ellipse, or a shape drawn by hand on
//! the canvas), each keyable; and how a key moves on to the next (its ease, a curve).

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::keys::Ease;
use lightair_render::sequence::{BlendMode, Clip, Keyer, Mask, MaskMode, MaskShape};

use super::EditSession;
use super::looks::label;
use crate::ui::{self, tok};

/// A shape being drawn on the canvas: its clip, and the points so far (picture fractions).
pub(super) struct Drawing {
    pub clip: Id,
    pub points: Vec<(f32, f32)>,
}

/// The key colours offered (and the one picked from the picture, when it is).
const KEY_COLOURS: [(u32, &str); 3] = [(0x00FF00, "Green"), (0x0047BB, "Blue"), (0xFF00FF, "Magenta")];

impl EditSession {
    /// The Compose tab: blend, key, masks.
    pub(super) fn compose_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let me = cx.entity().downgrade();
        let blend = c.blend;
        let blends =
            Button::new("ed-blend").label(blend.name()).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    for (name, b) in BlendMode::ALL {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(name).checked(b == blend).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.change(
                                    |s| {
                                        if let Some(c) = s.clip_mut(cid) {
                                            c.blend = b
                                        }
                                    },
                                    cx,
                                )
                            });
                        }));
                    }
                    menu
                },
            );
        let kind = match c.key {
            None => 0,
            Some(Keyer::Chroma { .. }) => 1,
            Some(Keyer::Luma { .. }) => 2,
        };
        let mut body = body.child(label("BLEND")).child(blends).child(label("KEY")).child(self.segmented(
            "ed-key-kind".into(),
            &[("None", 0), ("Colour", 1), ("Brightness", 2)],
            kind,
            move |this, v, cx| {
                this.change(
                    |s| {
                        if let Some(c) = s.clip_mut(cid) {
                            c.key = match v {
                                1 => Some(Keyer::green()),
                                2 => Some(Keyer::luma()),
                                _ => None,
                            }
                        }
                    },
                    cx,
                )
            },
            cx,
        ));
        match c.key {
            Some(Keyer::Chroma { color, .. }) => {
                let mut swatches = div().flex().gap_1p5();
                for (n, (rgb_, name)) in KEY_COLOURS.into_iter().enumerate() {
                    swatches = swatches.child(
                        div()
                            .id(("ed-key-colour", n))
                            .size(px(24.))
                            .rounded(px(6.))
                            .border_2()
                            .border_color(if color == rgb_ { tok::text() } else { tok::border() })
                            .bg(rgb(rgb_))
                            .cursor_pointer()
                            .tooltip(ui::tip(name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change(
                                    |s| {
                                        if let Some(Some(Keyer::Chroma { color, .. })) =
                                            s.clip_mut(cid).map(|c| c.key.as_mut())
                                        {
                                            *color = rgb_
                                        }
                                    },
                                    cx,
                                )
                            })),
                    );
                }
                body = body
                    .child(swatches)
                    .child(self.keyed(
                        c,
                        "key.similarity",
                        "Similarity",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.02,
                        (0.0, 1.0),
                        cx,
                    ))
                    .child(self.keyed(
                        c,
                        "key.smoothness",
                        "Smoothness",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.01,
                        (0.0, 1.0),
                        cx,
                    ))
                    .child(self.keyed(
                        c,
                        "key.spill",
                        "Spill",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.01,
                        (0.0, 1.0),
                        cx,
                    ));
            }
            Some(Keyer::Luma { .. }) => {
                body = body
                    .child(self.keyed(
                        c,
                        "key.low",
                        "Darkest kept",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.02,
                        (0.0, 1.0),
                        cx,
                    ))
                    .child(self.keyed(
                        c,
                        "key.high",
                        "Brightest kept",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.02,
                        (0.0, 1.0),
                        cx,
                    ))
                    .child(self.keyed(
                        c,
                        "key.softness",
                        "Softness",
                        Rc::new(|v| format!("{:.0}%", v * 100.0)),
                        0.01,
                        (0.0, 1.0),
                        cx,
                    ));
            }
            None => {}
        }
        body = body.child(self.masks_section(c, cx));
        body
    }

    /// The masks: each with its shape, mode, box, rotation, feather, opacity and invert; + adds
    /// one (a rectangle, an ellipse, or one drawn on the canvas).
    fn masks_section(&self, c: &Clip, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let me = cx.entity().downgrade();
        let add =
            Button::new("ed-mask-add").icon(ui::icon("plus")).ghost().xsmall().tooltip("Add a mask").dropdown_menu(
                move |menu, _, _| {
                    let (a, b, d) = (me.clone(), me.clone(), me.clone());
                    menu.item(PopupMenuItem::new("Rectangle").on_click(move |_, _, cx| {
                        let _ = a.update(cx, |this, cx| {
                            this.change(
                                |s| {
                                    if let Some(c) = s.clip_mut(cid) {
                                        c.masks.push(Mask::new(MaskShape::Rectangle { radius: 0.0 }))
                                    }
                                },
                                cx,
                            )
                        });
                    }))
                    .item(PopupMenuItem::new("Ellipse").on_click(move |_, _, cx| {
                        let _ = b.update(cx, |this, cx| {
                            this.change(
                                |s| {
                                    if let Some(c) = s.clip_mut(cid) {
                                        c.masks.push(Mask::new(MaskShape::Ellipse))
                                    }
                                },
                                cx,
                            )
                        });
                    }))
                    .item(PopupMenuItem::new("Draw on the canvas…").on_click(move |_, _, cx| {
                        let _ = d.update(cx, |this, cx| {
                            this.drawing = Some(Drawing { clip: cid, points: Vec::new() });
                            cx.notify();
                        });
                    }))
                },
            );
        let mut out = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().items_center().child(div().flex_1().child(label("MASKS"))).child(add));
        if let Some(d) = self.drawing.as_ref().filter(|d| d.clip == cid) {
            let n = d.points.len();
            out = out.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(tok::warn())
                            .child(format!("Click round the shape on the canvas ({n} points)")),
                    )
                    .child(
                        Button::new("ed-draw-done")
                            .label("Done")
                            .xsmall()
                            .primary()
                            .disabled(n < 3)
                            .on_click(cx.listener(|this, _, _, cx| this.finish_drawing(cx))),
                    )
                    .child(Button::new("ed-draw-cancel").label("Cancel").xsmall().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.drawing = None;
                            cx.notify();
                        },
                    ))),
            );
        }
        for (n, m) in c.masks.iter().enumerate() {
            let mid = m.id;
            let shape = match m.shape {
                MaskShape::Rectangle { .. } => "Rectangle",
                MaskShape::Ellipse => "Ellipse",
                MaskShape::Path { .. } => "Drawn",
            };
            let p = |k: &str| format!("mask.{mid}.{k}");
            let pct: Rc<dyn Fn(f32) -> String> = Rc::new(|v| format!("{:.0}%", v * 100.0));
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(tok::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(format!(
                                "{} {}",
                                shape,
                                n + 1
                            )))
                            .child(
                                Button::new(("ed-mask-invert", n))
                                    .label("Invert")
                                    .xsmall()
                                    .when(m.invert, |b| b.primary())
                                    .when(!m.invert, |b| b.ghost())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.change(
                                            |s| {
                                                if let Some(m) = s
                                                    .clip_mut(cid)
                                                    .and_then(|c| c.masks.iter_mut().find(|m| m.id == mid))
                                                {
                                                    m.invert = !m.invert
                                                }
                                            },
                                            cx,
                                        )
                                    })),
                            )
                            .child(ui::icon_button(("ed-mask-x", n), "trash", tok::text_secondary()).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.change(
                                        |s| {
                                            if let Some(c) = s.clip_mut(cid) {
                                                c.masks.retain(|m| m.id != mid)
                                            }
                                        },
                                        cx,
                                    )
                                }),
                            )),
                    )
                    .when(n > 0, |d| {
                        d.child(self.segmented(
                            SharedString::from(format!("ed-mask-mode-{n}")),
                            &[
                                ("Add", MaskMode::Add),
                                ("Subtract", MaskMode::Subtract),
                                ("Intersect", MaskMode::Intersect),
                            ],
                            m.mode,
                            move |this, v, cx| {
                                this.change(
                                    |s| {
                                        if let Some(m) =
                                            s.clip_mut(cid).and_then(|c| c.masks.iter_mut().find(|m| m.id == mid))
                                        {
                                            m.mode = v
                                        }
                                    },
                                    cx,
                                )
                            },
                            cx,
                        ))
                    })
                    .child(self.keyed(c, p("x"), "Across", pct.clone(), 0.02, (-1.0, 2.0), cx))
                    .child(self.keyed(c, p("y"), "Down", pct.clone(), 0.02, (-1.0, 2.0), cx))
                    .child(self.keyed(c, p("w"), "Width", pct.clone(), 0.02, (0.01, 3.0), cx))
                    .child(self.keyed(c, p("h"), "Height", pct.clone(), 0.02, (0.01, 3.0), cx))
                    .child(self.keyed(
                        c,
                        p("rotation"),
                        "Rotate",
                        Rc::new(|v| format!("{v:.0}°")),
                        5.0,
                        (-360.0, 360.0),
                        cx,
                    ))
                    .child(self.keyed(c, p("feather"), "Feather", pct.clone(), 0.005, (0.0, 0.5), cx))
                    .child(self.keyed(c, p("opacity"), "Opacity", pct, 0.05, (0.0, 1.0), cx)),
            );
        }
        out
    }

    /// A click on the canvas while a shape is drawn: a point (picture fractions); true if it
    /// took the click.
    pub(super) fn drawing_click(&mut self, p: (f32, f32), cx: &mut Context<Self>) -> bool {
        let Some(clip) = self.drawing.as_ref().map(|d| d.clip) else { return false };
        let Some(at) = self.placed.iter().rev().find(|q| q.clip == clip).copied() else { return true };
        let fx = (p.0 - (at.center.0 - at.size.0 / 2.0)) / at.size.0.max(1.0);
        let fy = (p.1 - (at.center.1 - at.size.1 / 2.0)) / at.size.1.max(1.0);
        if let Some(d) = &mut self.drawing {
            d.points.push((fx, fy));
        }
        cx.notify();
        true
    }

    /// The shape drawn becomes a mask: its box round the points, the points in the box.
    fn finish_drawing(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.drawing.take() else { return };
        if d.points.len() < 3 {
            return;
        }
        let (x0, x1) = d.points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = d.points.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let (w, h) = ((x1 - x0).max(0.01), (y1 - y0).max(0.01));
        let points = d.points.iter().map(|p| ((p.0 - x0) / w, (p.1 - y0) / h)).collect();
        let mut m = Mask::new(MaskShape::Path { points });
        (m.x, m.y, m.w, m.h) = (x0 + w / 2.0, y0 + h / 2.0, w, h);
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(d.clip) {
                    c.masks.push(m)
                }
            },
            cx,
        );
    }

    /// The selected clip's masks (and a shape being drawn), outlined over the canvas: `to_px`
    /// takes result pixels to the player's.
    pub(super) fn masks_overlay(&self, to_px: &dyn Fn(f32, f32) -> (f32, f32), k: f32) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(c) = self.selected.and_then(|id| self.seq()?.clip(id)) else { return out };
        let Some(at) = self.placed.iter().rev().find(|q| q.clip == c.id).copied() else { return out };
        let origin = (at.center.0 - at.size.0 / 2.0, at.center.1 - at.size.1 / 2.0);
        let to = |fx: f32, fy: f32| to_px(origin.0 + fx * at.size.0, origin.1 + fy * at.size.1);
        for m in c.masks_at(self.playhead) {
            let (x, y) = to(m.x - m.w / 2.0, m.y - m.h / 2.0);
            let (w, h) = (m.w * at.size.0 * k, m.h * at.size.1 * k);
            out.push(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h))
                    .border_1()
                    .border_color(rgb(0xFACC15))
                    .when(matches!(m.shape, MaskShape::Ellipse), |d| d.rounded_full())
                    .into_any_element(),
            );
        }
        if let Some(d) = self.drawing.as_ref().filter(|d| d.clip == c.id) {
            for (x, y) in d.points.iter().map(|p| to(p.0, p.1)) {
                out.push(
                    div()
                        .absolute()
                        .left(px(x - 3.0))
                        .top(px(y - 3.0))
                        .size(px(6.))
                        .rounded_full()
                        .bg(rgb(0xFACC15))
                        .into_any_element(),
                );
            }
        }
        out
    }

    /// How the keys of `props` at the playhead move on: a menu of eases, and the curve.
    pub(super) fn ease_control(&self, c: &Clip, props: &[String], cx: &mut Context<Self>) -> Option<AnyElement> {
        let rel = self.playhead.checked_sub(c.start_ms)?;
        let current =
            props.iter().find_map(|p| c.anim.get(p)?.iter().find(|k| k.at_ms.abs_diff(rel) < 40).map(|k| k.ease))?;
        let (cid, ps) = (c.id, props.to_vec());
        let me = cx.entity().downgrade();
        let id = SharedString::from(format!("ed-ease-{}", props.join("+")));
        Some(
            Button::new(id)
                .icon(ui::icon("spline"))
                .ghost()
                .xsmall()
                .tooltip("How it moves on to the next key")
                .dropdown_menu(move |mut menu, _, _| {
                    for (name, e) in Ease::ALL {
                        let (me, ps) = (me.clone(), ps.clone());
                        menu = menu.item(PopupMenuItem::new(name).checked(e == current).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.set_ease(cid, &ps, e, cx));
                        }));
                    }
                    let (me, ps) = (me.clone(), ps.clone());
                    menu.separator().item(
                        PopupMenuItem::new("Curve…").checked(matches!(current, Ease::Bezier { .. })).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| {
                                    let (x1, y1, x2, y2) = current.handles().unwrap_or((0.333, 0.0, 0.667, 1.0));
                                    this.set_ease(cid, &ps, Ease::Bezier { x1, y1, x2, y2 }, cx);
                                    this.curve_of = Some((cid, ps.clone()));
                                });
                            },
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    fn set_ease(&mut self, clip: Id, props: &[String], e: Ease, cx: &mut Context<Self>) {
        let at = self.playhead;
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    for p in props {
                        c.set_ease(p, at, e);
                    }
                }
            },
            cx,
        );
    }

    /// The curve of the key being shaped: drawn, its two handles as numbers.
    pub(super) fn curve_editor(&self, c: &Clip, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (cid, props) = self.curve_of.clone().filter(|(id, _)| *id == c.id)?;
        let rel = self.playhead.checked_sub(c.start_ms)?;
        let ease =
            props.iter().find_map(|p| c.anim.get(p)?.iter().find(|k| k.at_ms.abs_diff(rel) < 40).map(|k| k.ease))?;
        let Ease::Bezier { x1, y1, x2, y2 } = ease else { return None };
        let field =
            |n: usize, label_: &'static str, v: f32, f: fn(&mut (f32, f32, f32, f32), f32), cx: &mut Context<Self>| {
                let ps = props.clone();
                let field = crate::number_field::Field {
                    key: SharedString::from(format!("ed-curve-{n}")),
                    label: div().text_size(px(10.)).child(label_).into_any_element(),
                    value: v,
                    text: format!("{v:.2}"),
                    step: 0.01,
                    snap: 0.01,
                    reset: None,
                    apply: Rc::new(move |this: &mut Self, v, cx| {
                        let mut h = (x1, y1, x2, y2);
                        f(&mut h, v);
                        let e = Ease::Bezier { x1: h.0.clamp(0.0, 1.0), y1: h.1, x2: h.2.clamp(0.0, 1.0), y2: h.3 };
                        this.set_ease(cid, &ps, e, cx);
                    }),
                };
                div().flex_1().child(crate::number_field::field(&self.number_fields, field, cx))
            };
        // the curve, drawn: time across, the value's share up
        let curve = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                let at = |x: f32, y: f32| point(b.origin.x + px(x * w), b.origin.y + px(h - y * h * 0.8 - h * 0.1));
                let mut path = gpui_kit::PathBuilder::stroke(px(2.));
                path.move_to(at(0.0, 0.0));
                for i in 1..=40 {
                    let k = i as f32 / 40.0;
                    path.line_to(at(k, Ease::Bezier { x1, y1, x2, y2 }.apply(k)));
                }
                if let Ok(p) = path.build() {
                    window.paint_path(p, rgb(0xFACC15));
                }
            },
        )
        .w_full()
        .h(px(90.));
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(tok::border())
                .child(div().flex().items_center().child(div().flex_1().child(label("CURVE"))).child(
                    ui::icon_button("ed-curve-close", "x", tok::text_secondary()).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.curve_of = None;
                            cx.notify();
                        },
                    )),
                ))
                .child(div().rounded(px(6.)).bg(tok::bg_app()).child(curve))
                .child(div().flex().gap_1().child(field(0, "X1", x1, |h, v| h.0 = v, cx)).child(field(
                    1,
                    "Y1",
                    y1,
                    |h, v| h.1 = v,
                    cx,
                )))
                .child(div().flex().gap_1().child(field(2, "X2", x2, |h, v| h.2 = v, cx)).child(field(
                    3,
                    "Y2",
                    y2,
                    |h, v| h.3 = v,
                    cx,
                )))
                .into_any_element(),
        )
    }
}
