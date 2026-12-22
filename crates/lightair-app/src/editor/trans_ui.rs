//! Transitions on the timeline (lightair-docs/lightair/docs/plans/transitions.md, step 1): a
//! transition is a dark glass block over its cut, picked by a click (outlined in Lightair red,
//! its free ends grips that lengthen it), deleted with ⌫, and shown in its own Inspector (its
//! kind, length and where it sits over the cut). One dragged in from the Looks panel takes its
//! shape at the nearest cut while it's held there, the cut drawn red; away from cuts it says
//! where it can go.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::{Clip, MediaKind, Transition, TransitionAlign, TransitionEase, TransitionKind, Track, TrackKind};

use super::{CLIP_HEAD, Drag, EditSession, grids};
use crate::ui::{self, tok};

/// How near a cut (px) a dragged transition takes its shape there.
const SNAP_PX: f32 = 24.0;
/// A grip's width (px).
const GRIP: f32 = 8.0;

/// A transition being dragged in from the Looks panel: the track it's over, and the cut it's
/// near (the clip after it), or where along the lane it is when it's near none.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum TransGhost {
    AtCut { track: usize, clip: Id },
    Away { track: usize, x: f32 },
}

/// A transition's picture on its block: Live's own each have theirs.
fn icon_of(kind: TransitionKind) -> &'static str {
    use TransitionKind as K;
    match kind {
        K::Move => "move",
        K::Stinger => "star",
        K::Scene | K::Composition => "layers-2",
        K::Slide | K::Push | K::Cover => "arrow-left",
        K::SlideRight => "arrow-right",
        K::SlideUp => "arrow-up",
        K::SlideDown => "arrow-down",
        K::DipToBlack | K::DipToWhite | K::DipToColour => "circle",
        _ => "blend",
    }
}

impl EditSession {
    /// The transition before `clip` (on its cut), if it has one and the cut is still there.
    fn transition_at(&self, clip: Id) -> Option<(Transition, Clip, Clip)> {
        let s = self.seq()?;
        let c = s.clip(clip)?.clone();
        let prev = s.before(clip)?.clone();
        Some((c.transition?, prev, c))
    }

    /// The block drawn over `c`'s cut on its lane (`top` and `height`: the clips' body).
    pub(super) fn transition_block(&self, c: &Clip, top: f32, height: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tn = c.transition?;
        let (s, e) = tn.window(c.start_ms);
        let (x0, x1) = (self.x_of(s), self.x_of(e));
        let w = (x1 - x0).max(14.0);
        let picked = self.picked_transition == Some(c.id);
        let cid = c.id;
        let secs = format!("{:.1} s", tn.duration_ms as f32 / 1000.0);
        // (the kind's name too where there's room beside the grips)
        let room = if picked { 150.0 } else { 110.0 };
        let label = if w >= room { format!("{} · {secs}", tn.kind.name()) } else { secs };
        let grip = |right: bool, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("ed-tn-grip-{cid}-{right}")))
                .absolute()
                .top_0()
                .bottom_0()
                .when(right, |d| d.right_0().border_l_1())
                .when(!right, |d| d.left_0().border_r_1())
                .border_color(rgba(0xFFFFFF22))
                .w(px(GRIP))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(2.))
                .cursor(CursorStyle::ResizeLeftRight)
                .child(div().w(px(1.5)).h(px(10.)).rounded(px(1.)).bg(rgba(0xFFFFFFB0)))
                .child(div().w(px(1.5)).h(px(10.)).rounded(px(1.)).bg(rgba(0xFFFFFFB0)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let from = this.seq().and_then(|s| s.clip(cid)).and_then(|c| c.transition).map_or(500, |t| t.duration_ms);
                        this.begin_drag(Drag::TransitionEdge { clip: cid, right, x: f32::from(ev.position.x), from });
                        cx.notify();
                    }),
                )
        };
        // the free ends: both when it's centred on the cut, the one away from it otherwise
        let (left_grip, right_grip) = match tn.align {
            TransitionAlign::Centred => (true, true),
            TransitionAlign::Before => (true, false),
            TransitionAlign::After => (false, true),
        };
        Some(
            div()
                .id(SharedString::from(format!("ed-tn-{cid}")))
                .absolute()
                .left(px(x0))
                .top(px(top))
                .w(px(w))
                .h(px(height.max(12.0)))
                .rounded(px(6.))
                .overflow_hidden()
                .bg(rgba(0x141418E0))
                .border_1()
                .border_color(if picked { tok::live() } else { rgba(0xFFFFFF38).into() })
                .when(picked, |d| d.border(px(1.5)))
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .px(px(if picked { GRIP + 4.0 } else { 4.0 }))
                .whitespace_nowrap()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text())
                .cursor_pointer()
                .child(ui::icon(icon_of(tn.kind)).flex_none().size(px(11.)))
                .when(w >= 44.0, |d| d.child(div().min_w_0().truncate().child(label)))
                .when(picked && left_grip, |d| d.child(grip(false, cx)))
                .when(picked && right_grip, |d| d.child(grip(true, cx)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.pick_transition(cid);
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    /// A grip dragged to `x` (window px): the transition lengthened or shortened, never past
    /// either clip's end.
    pub(super) fn drag_transition_edge(&mut self, clip: Id, right: bool, x0: f32, from: u64, x: f32) {
        let dms = ((x - x0) / self.pps() * 1000.0).round() as i64;
        let Some((tn, prev, c)) = self.transition_at(clip) else { return };
        let grow = match (tn.align, right) {
            (TransitionAlign::Centred, true) => 2 * dms,
            (TransitionAlign::Centred, false) => -2 * dms,
            (_, true) => dms,
            (_, false) => -dms,
        };
        let longest = tn.longest(prev.len_ms(), c.len_ms());
        let d = (from as i64 + grow).clamp(100, longest as i64) as u64;
        let d = d / 50 * 50;
        if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip))
            && let Some(t) = c.transition.as_mut()
        {
            t.duration_ms = d.max(100);
        }
        self.note = Some(format!("Transition {:.1} s", d as f32 / 1000.0).into());
        self.after_drag_change();
    }

    /// A transition picked: only it (no clip stays picked with it).
    pub(super) fn pick_transition(&mut self, clip: Id) {
        self.pick_only(None);
        self.picked_transition = Some(clip);
    }

    /// ⌫ with a transition picked: it goes (one step). Whether there was one.
    pub(super) fn delete_picked_transition(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(cid) = self.picked_transition.take() else { return false };
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(cid) {
                    c.transition = None;
                }
            },
            cx,
        );
        true
    }

    fn set_transition(&mut self, cid: Id, f: impl FnOnce(&mut Transition, u64, u64), cx: &mut Context<Self>) {
        self.change(
            |s| {
                let before = s.before(cid).map_or(0, Clip::len_ms);
                if let Some(c) = s.clip_mut(cid) {
                    let after = c.len_ms();
                    let Some(t) = c.transition.as_mut() else { return };
                    f(t, before, after);
                    t.duration_ms = t.duration_ms.clamp(100, t.longest(before, after));
                }
            },
            cx,
        );
    }

    /// The picked transition's Inspector: its kind, its length, where it sits over the cut,
    /// and Delete.
    pub(super) fn transition_inspector(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Div)> {
        let cid = self.picked_transition?;
        let (tn, prev, c) = self.transition_at(cid)?;
        let name = |m: Id, c: &Clip| {
            self.medium(m).map(|m| m.name.clone()).or_else(|| c.content.as_ref().map(super::looks::content_name)).unwrap_or_else(|| "Clip".into())
        };
        let head = self.inspector_head("blend", "Transition".to_string(), format!("{} → {}", name(prev.media, &prev), name(c.media, &c)));
        let me = cx.entity().downgrade();
        let current = tn.kind;
        let kinds = Button::new("ed-tn-kind").label(tn.kind.name()).xsmall().outline().w_full().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for section in TransitionKind::SECTIONS {
                menu = menu.label(section);
                for (n, kind) in TransitionKind::ALL.iter().copied().filter(|(_, k)| k.section() == section) {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(n).checked(kind == current).on_click(move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| this.set_transition(cid, |t, _, _| t.kind = kind, cx));
                    }));
                }
            }
            menu.max_h(px(420.)).scrollable(true)
        });
        let length = crate::number_field::Field {
            key: SharedString::from(format!("ed-tn-len-{cid}")),
            label: div().into_any_element(),
            value: tn.duration_ms as f32 / 1000.0,
            text: format!("{:.1} s", tn.duration_ms as f32 / 1000.0),
            step: 0.05,
            snap: 0.1,
            reset: Some(0.5),
            apply: std::rc::Rc::new(move |this: &mut Self, v, cx| {
                this.set_transition(cid, |t, _, _| t.duration_ms = (v.max(0.1) * 1000.0).round() as u64, cx)
            }),
        };
        let align = self.segmented(
            "ed-tn-align".into(),
            &[("Centred", TransitionAlign::Centred), ("Before", TransitionAlign::Before), ("After", TransitionAlign::After)],
            tn.align,
            move |this, v, cx| this.set_transition(cid, |t, _, _| t.align = v, cx),
            cx,
        );
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_4()
            .child(super::looks::label("KIND"))
            .child(kinds)
            .child(super::kit::row_of("Length").child(div().flex_1().child(crate::number_field::field(&self.number_fields, length, cx))))
            .child(super::kit::row_of("Over the cut").child(div().flex_1().child(align)))
            .children(self.transition_extras(cid, &tn, cx))
            .child(
                div().flex().justify_end().pt_2().child(
                    Button::new("ed-tn-delete").label("Delete transition").icon(ui::icon("trash")).xsmall().outline().on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.picked_transition = Some(cid);
                            this.delete_picked_transition(cx);
                        },
                    )),
                ),
            );
        Some((head, body))
    }

    /// The rows that depend on its kind (a dip's colour, the medium it plays, a stinger's cut),
    /// its ease and its sound.
    fn transition_extras(&self, cid: Id, tn: &Transition, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Vec::new();
        if tn.kind == TransitionKind::DipToColour {
            let current = tn.colour.unwrap_or(0x000000);
            let mut row = div().flex().gap_1();
            for (n, c) in [(0usize, 0x000000u32), (1, 0xFFFFFF), (2, 0xFF3B4A), (3, 0x3B82F6), (4, 0xFACC15), (5, 0x10B981)] {
                row = row.child(
                    div()
                        .id(("ed-tn-colour", n))
                        .size(px(20.))
                        .rounded(px(4.))
                        .bg(rgb(c))
                        .border_2()
                        .border_color(if c == current { tok::live() } else { tok::border_strong() })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_transition(cid, |t, _, _| t.colour = Some(c), cx))),
                );
            }
            out.push(super::kit::row_of("Colour").child(row).into_any_element());
        }
        if tn.kind.needs_source() {
            let want = |k: MediaKind| match tn.kind {
                TransitionKind::LumaMatte => matches!(k, MediaKind::Image | MediaKind::Video),
                TransitionKind::Composition | TransitionKind::Scene => matches!(k, MediaKind::Composition | MediaKind::Video),
                _ => k == MediaKind::Video,
            };
            // (a medium's length: a stinger, scene or composition runs its own length)
            let media: Vec<(Id, String, u64, MediaKind)> = self
                .project
                .as_ref()
                .map(|p| p.media.iter().filter(|m| want(m.kind)).map(|m| (m.id, m.name.clone(), m.duration_ms, m.kind)).collect())
                .unwrap_or_default();
            let kind = tn.kind;
            let name = tn.source.and_then(|s| media.iter().find(|(id, ..)| *id == s)).map_or("Pick a medium".to_string(), |(_, n, ..)| n.clone());
            let me = cx.entity().downgrade();
            let picked = tn.source;
            out.push(
                super::kit::row_of(if kind == TransitionKind::LumaMatte { "Matte" } else { "Plays" })
                    .child(div().flex_1().child(Button::new("ed-tn-source").label(name).xsmall().outline().w_full().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                        for (id, n, len, mk) in media.clone() {
                            let me = me.clone();
                            menu = menu.item(PopupMenuItem::new(n).checked(picked == Some(id)).on_click(move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| {
                                    this.set_transition(
                                        cid,
                                        |t, _, _| {
                                            t.source = Some(id);
                                            // what plays over the cut takes as long as it runs
                                            if kind != TransitionKind::LumaMatte && mk != MediaKind::Image && len > 0 {
                                                t.duration_ms = len;
                                                t.cut_ms = t.cut_ms.min(len);
                                            }
                                        },
                                        cx,
                                    )
                                });
                            }));
                        }
                        menu
                    })))
                    .into_any_element(),
            );
            if tn.kind == TransitionKind::LumaMatte {
                let soft = tn.soft.unwrap_or(0.1);
                let f = crate::number_field::Field {
                    key: SharedString::from(format!("ed-tn-soft-{cid}")),
                    label: div().into_any_element(),
                    value: soft * 100.0,
                    text: format!("{:.0}%", soft * 100.0),
                    step: 1.0,
                    snap: 1.0,
                    reset: Some(10.0),
                    apply: std::rc::Rc::new(move |this: &mut Self, v, cx| {
                        this.set_transition(cid, |t, _, _| t.soft = Some((v / 100.0).clamp(0.01, 1.0)), cx)
                    }),
                };
                out.push(super::kit::row_of("Softness").child(div().flex_1().child(crate::number_field::field(&self.number_fields, f, cx))).into_any_element());
            } else {
                let f = crate::number_field::Field {
                    key: SharedString::from(format!("ed-tn-cut-{cid}")),
                    label: div().into_any_element(),
                    value: tn.cut_ms as f32 / 1000.0,
                    // (0: halfway through what it plays)
                    text: if tn.cut_ms == 0 { "Middle".to_string() } else { format!("{:.2} s", tn.cut_ms as f32 / 1000.0) },
                    step: 0.02,
                    snap: 0.01,
                    reset: Some(0.0),
                    apply: std::rc::Rc::new(move |this: &mut Self, v, cx| {
                        this.set_transition(cid, |t, _, _| t.cut_ms = ((v.max(0.0) * 1000.0).round() as u64).min(t.duration_ms), cx)
                    }),
                };
                out.push(super::kit::row_of("Cut at").child(div().flex_1().child(crate::number_field::field(&self.number_fields, f, cx))).into_any_element());
            }
        }
        // its ease
        let ease_now = match tn.ease {
            TransitionEase::Bend(_) => TransitionEase::Bend(0.0),
            e => e,
        };
        let ease = self.segmented(
            "ed-tn-ease".into(),
            &[
                ("Auto", TransitionEase::Auto),
                ("Linear", TransitionEase::Linear),
                ("In", TransitionEase::In),
                ("Out", TransitionEase::Out),
                ("In-out", TransitionEase::InOut),
                ("Bent", TransitionEase::Bend(0.0)),
            ],
            ease_now,
            move |this, v, cx| {
                this.set_transition(
                    cid,
                    |t, _, _| {
                        t.ease = match (v, t.ease) {
                            (TransitionEase::Bend(_), TransitionEase::Bend(b)) => TransitionEase::Bend(b),
                            (TransitionEase::Bend(_), _) => TransitionEase::Bend(0.5),
                            (v, _) => v,
                        }
                    },
                    cx,
                )
            },
            cx,
        );
        out.push(super::looks::label("MOVES").into_any_element());
        out.push(div().child(ease).into_any_element());
        if let TransitionEase::Bend(b) = tn.ease {
            let f = crate::number_field::Field {
                key: SharedString::from(format!("ed-tn-bend-{cid}")),
                label: div().into_any_element(),
                value: b,
                text: format!("{b:+.2}"),
                step: 0.02,
                snap: 0.05,
                reset: Some(0.0),
                apply: std::rc::Rc::new(move |this: &mut Self, v, cx| this.set_transition(cid, |t, _, _| t.ease = TransitionEase::Bend(v.clamp(-1.0, 1.0)), cx)),
            };
            out.push(super::kit::row_of("Bend").child(div().flex_1().child(crate::number_field::field(&self.number_fields, f, cx))).into_any_element());
        }
        // its sound
        out.push(super::looks::label("SOUND").into_any_element());
        let fade = tn.sound.crossfade;
        out.push(
            super::kit::row_of("Cross-fade")
                .child(
                    ui::switch_small(SharedString::from(format!("ed-tn-xf-{cid}")), fade)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_transition(cid, |t, _, _| t.sound.crossfade = !fade, cx))),
                )
                .into_any_element(),
        );
        let off = crate::number_field::Field {
            key: SharedString::from(format!("ed-tn-off-{cid}")),
            label: div().into_any_element(),
            value: tn.sound.offset_ms as f32 / 1000.0,
            text: match tn.sound.offset_ms {
                0 => "With the picture".to_string(),
                o if o < 0 => format!("J · {:.2} s early", -o as f32 / 1000.0),
                o => format!("L · {:.2} s on", o as f32 / 1000.0),
            },
            step: 0.02,
            snap: 0.05,
            reset: Some(0.0),
            apply: std::rc::Rc::new(move |this: &mut Self, v, cx| {
                this.set_transition(cid, |t, _, _| t.sound.offset_ms = (v.clamp(-5.0, 5.0) * 1000.0).round() as i64, cx)
            }),
        };
        out.push(super::kit::row_of("J / L cut").child(div().flex_1().child(crate::number_field::field(&self.number_fields, off, cx))).into_any_element());
        let sounds: Vec<(Id, String)> = self
            .project
            .as_ref()
            .map(|p| p.media.iter().filter(|m| m.kind == MediaKind::Audio).map(|m| (m.id, m.name.clone())).collect())
            .unwrap_or_default();
        let whoosh = tn.sound.whoosh;
        let wname = whoosh.and_then(|w| sounds.iter().find(|(id, _)| *id == w)).map_or("None".to_string(), |(_, n)| n.clone());
        let me = cx.entity().downgrade();
        out.push(
            super::kit::row_of("Whoosh")
                .child(div().flex_1().child(Button::new("ed-tn-whoosh").label(wname).xsmall().outline().w_full().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
                    let none = me.clone();
                    menu = menu.item(PopupMenuItem::new("None").checked(whoosh.is_none()).on_click(move |_, _, cx| {
                        let _ = none.update(cx, |this, cx| this.set_transition(cid, |t, _, _| t.sound.whoosh = None, cx));
                    }));
                    for (id, n) in sounds.clone() {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(n).checked(whoosh == Some(id)).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.set_transition(cid, |t, _, _| t.sound.whoosh = Some(id), cx));
                        }));
                    }
                    menu
                })))
                .into_any_element(),
        );
        out
    }

    // ------------------------------------------------------------ the Transitions panel

    /// The Transitions panel (lightair-docs plans/transitions.md, the panel): one bar (search, a
    /// kind menu that scrolls to its kind, ☆ for the starred ones), then each kind's transitions,
    /// four to a row. A card plays while the pointer's over it; a red dot marks the new ones and
    /// LIVE Live's. Drag one to a cut, double-click it for the cut nearest the playhead, or
    /// click it with a clip after a cut picked.
    pub(super) fn transitions_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.trans_search.is_none() {
            let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search"));
            let sub = cx.subscribe(&input, |this, _, _: &gpui_kit::component::input::InputEvent, cx| {
                this.trans_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.trans_search = Some(input);
        }
        let query = self.trans_search.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let width = self.trans_width.get();
        // four to a row, as wide as the panel lets them be; three when four would be too narrow
        // for their names (a word on a line of its own, two lines at most)
        let cols = match width {
            w if w == 0.0 || w >= 330.0 => 4,
            w if w >= 170.0 => 3,
            _ => 2,
        };
        let current = self.picked_picture().and_then(|c| c.transition.map(|t| t.kind));
        let favs = self.trans_favourites();
        let only_favs = self.trans_only_favs.get();
        // the kinds shown, in order (the menu scrolls to one)
        let mut sections: Vec<(&'static str, Div)> = Vec::new();
        for section in TransitionKind::SECTIONS {
            let mut grid = super::grids::cards(cols);
            let mut n = 0;
            for (i, (name, kind)) in TransitionKind::ALL.iter().enumerate() {
                let kind = *kind;
                if kind.section() != section || (!query.is_empty() && !name.to_lowercase().contains(&query)) || (only_favs && !favs.contains(&kind)) {
                    continue;
                }
                n += 1;
                grid = grid.child(self.transition_card(i, name, kind, current == Some(kind), favs.contains(&kind), cx));
            }
            if n > 0 {
                sections.push((section, div().flex().flex_col().gap_2().pb_3().child(super::grids::section_head(section, Some(n))).child(grid)));
            }
        }
        let shown: Vec<&'static str> = sections.iter().map(|(s, _)| *s).collect();
        let me = cx.entity().downgrade();
        let kinds_menu = Button::new("ed-tr-kinds").label("Kinds").icon(ui::icon("list")).xsmall().outline().dropdown_caret(true).dropdown_menu(move |mut menu, _, _| {
            for (n, s) in shown.iter().copied().enumerate() {
                let me = me.clone();
                menu = menu.item(PopupMenuItem::new(s).on_click(move |_, _, cx| {
                    let _ = me.update(cx, |this, cx| {
                        this.trans_scroll.scroll_to_top_of_item(n);
                        cx.notify();
                    });
                }));
            }
            menu
        });
        let star = div()
            .id("ed-tr-favs")
            .flex_none()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(if only_favs { tok::live() } else { tok::border_strong() })
            .cursor_pointer()
            .child(ui::icon("star").size(px(13.)).text_color(if only_favs { tok::live() } else { tok::text_secondary() }))
            .tooltip(ui::tip("Only the starred ones"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.trans_only_favs.set(!only_favs);
                this.trans_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }));
        let search = self.trans_search.as_ref().map(|i| {
            gpui_kit::component::input::Input::new(i).small().cleanable(true).prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary()))
        });
        let empty = sections.is_empty();
        let width_cell = self.trans_width.clone();
        let me = cx.entity().downgrade();
        let measure = canvas(
            move |b, _, cx| {
                let w = f32::from(b.size.width);
                let before = width_cell.replace(w);
                if [170.0, 330.0].iter().any(|edge| (before >= *edge) != (w >= *edge)) {
                    let me = me.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(measure)
            .child(
                div().flex_none().flex().items_center().gap_1p5().px_3().pt_2().pb_2().child(div().flex_1().min_w_0().children(search)).child(kinds_menu).child(star),
            )
            .child(
                div()
                    .id("ed-transitions")
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_3()
                    .children(sections.into_iter().map(|(_, d)| d))
                    .when(empty, |d| d.child(super::looks::line(if only_favs { "Star transitions to keep them here." } else { "No transition matches." })))
                    .track_scroll(&self.trans_scroll)
                    .overflow_y_scroll(),
            )
            .into_any_element()
    }

    /// One transition's card: its move, a red dot if it's new, LIVE if it's Live's, ☆ to star
    /// it; drag it to a cut, double-click it for the cut nearest the playhead.
    fn transition_card(&self, i: usize, name: &'static str, kind: TransitionKind, on: bool, starred: bool, cx: &mut Context<Self>) -> AnyElement {
        use super::grids::Look;
        let frames = self.transition_frames(i, kind);
        let group = SharedString::from(format!("ed-tr-card-{i}"));
        self.thumb_card(
            format!("ed-tr-{i}"),
            name,
            (frames, lightair_render::thumbs::STILL),
            on,
            Some(Look::Transition(Some(kind))),
            move |this, cx| this.apply_look(Look::Transition(Some(kind)), Vec::new(), cx),
            cx,
        )
        .relative()
        .group(group.clone())
        .when(kind.is_new(), |d| d.child(div().absolute().top(px(5.)).left(px(5.)).size(px(6.)).rounded_full().bg(tok::live())))
        .when(kind.from_live(), |d| {
            d.child(div().absolute().top(px(4.)).left(px(4.)).px_1().rounded(px(3.)).bg(rgba(0x000000A0)).text_size(px(9.)).text_color(tok::text_secondary()).child("LIVE"))
        })
        .child(
            div()
                .id(SharedString::from(format!("ed-tr-star-{i}")))
                .absolute()
                .top(px(3.))
                .right(px(3.))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(rgba(0x000000A0))
                .when(!starred, |d| d.invisible().group_hover(group.clone(), |d| d.visible()))
                .child(ui::icon("star").size(px(10.)).text_color(if starred { tok::warn() } else { tok::text_secondary() }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_trans_favourite(kind, cx);
                })),
        )
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            if ev.click_count() >= 2 {
                this.place_transition_near_playhead(kind, cx);
            }
        }))
        .into_any_element()
    }

    /// The frames a card plays: while it's hovered, the project's own (the cut nearest the
    /// playhead through it, once they're made); else the sample ones.
    fn transition_frames(&self, i: usize, kind: TransitionKind) -> Vec<std::path::PathBuf> {
        let hovered = self.thumbs.hovered(&format!("ed-tr-{i}"));
        if hovered && let Some((_, frames)) = self.trans_own.get(&kind) {
            return frames.clone();
        }
        (0..lightair_render::thumbs::FRAMES).map(|f| lightair_render::thumbs::transition(&self.thumbs.dir, i, f)).collect()
    }

    /// The pointer came over the `i`th transition's card: the two clips at the cut nearest the
    /// playhead through it at its default length, made off the window's thread (once for that
    /// cut as it is now), and the card plays them. With no cut, the card plays its samples.
    pub(super) fn hover_transition(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(&(_, kind)) = TransitionKind::ALL.get(i) else { return };
        let Some(o) = self.owned() else { return };
        let at = self.playhead;
        let near = o
            .seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video && !t.captions)
            .flat_map(|t| t.clips.windows(2).filter(|w| w[0].end_ms() == w[1].start_ms))
            .min_by_key(|w| w[1].start_ms.abs_diff(at))
            .map(|w| (w[0].clone(), w[1].clone()));
        let Some((a, b)) = near else { return };
        // the cut as it is (its clips and what they play): a new one is made when it changes
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            format!("{a:?}{b:?}").hash(&mut h);
            o.media.iter().filter(|m| m.id == a.media || m.id == b.media).for_each(|m| format!("{:?}", m.path).hash(&mut h));
            format!("{}-{:016x}", i, h.finish())
        };
        if self.trans_own.get(&kind).is_some_and(|(k, _)| *k == key) || self.trans_own_making.contains(&key) {
            return;
        }
        self.trans_own_making.push(key.clone());
        let media: Vec<_> = o.media.iter().filter(|m| m.id == a.media || m.id == b.media).cloned().collect();
        let dir = self.thumbs.dir.join("own");
        cx.spawn(async move |this, cx| {
            let k = key.clone();
            let made = cx
                .background_executor()
                .spawn(async move { lightair_render::thumbs::transition_on(&media, &a, &b, kind, &dir, &k) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.trans_own_making.retain(|m| *m != key);
                match made {
                    Ok(frames) => {
                        this.trans_own.insert(kind, (key, frames));
                        cx.emit(super::panels::Tick::Cards);
                    }
                    Err(e) => tracing::warn!("a transition's preview: {e}"),
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ the starred ones

    /// The starred transitions (Settings keep them).
    pub(super) fn trans_favourites(&self) -> Vec<TransitionKind> {
        let mut favs = self.trans_favs.borrow_mut();
        favs.get_or_insert_with(|| {
            crate::prefs::load_from(&crate::prefs::path())
                .editor
                .transition_favourites
                .iter()
                .filter_map(|n| serde_json::from_value(serde_json::Value::String(n.clone())).ok())
                .collect()
        })
        .clone()
    }

    /// ☆ on a transition's card: starred, or not any more.
    pub(super) fn toggle_trans_favourite(&mut self, kind: TransitionKind, cx: &mut Context<Self>) {
        let mut favs = self.trans_favourites();
        if let Some(i) = favs.iter().position(|k| *k == kind) {
            favs.remove(i);
        } else {
            favs.push(kind);
        }
        *self.trans_favs.borrow_mut() = Some(favs.clone());
        let path = crate::prefs::path();
        let mut prefs = crate::prefs::load_from(&path);
        prefs.editor.transition_favourites =
            favs.iter().filter_map(|k| serde_json::to_value(k).ok()).filter_map(|v| v.as_str().map(str::to_string)).collect();
        let _ = crate::prefs::save_to(&path, &prefs);
        cx.notify();
    }

    /// A transition double-clicked in the tab: on the cut nearest the playhead (on any picture
    /// track), replacing one there, one step.
    pub(super) fn place_transition_near_playhead(&mut self, kind: TransitionKind, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let at = self.playhead;
        let near = seq
            .tracks
            .iter()
            .flat_map(cuts)
            .min_by_key(|(_, cut)| cut.abs_diff(at))
            .map(|(c, _)| c);
        let Some(clip) = near else {
            self.note = Some("There's no cut between two clips to put it on.".into());
            cx.notify();
            return;
        };
        self.change(
            |s| {
                let before = s.before(clip).map_or(0, Clip::len_ms);
                if let Some(c) = s.clip_mut(clip) {
                    let after = c.len_ms();
                    let mut tn = c.transition.unwrap_or(Transition::new(kind, 500));
                    tn.kind = kind;
                    tn.duration_ms = tn.duration_ms.clamp(100, tn.longest(before, after));
                    c.transition = Some(tn);
                }
            },
            cx,
        );
        self.pick_transition(clip);
    }

    // ------------------------------------------------------------ dragged in

    /// A look dragged over `track`'s lane at `x` (lane px): a transition takes its shape at
    /// the nearest cut within reach.
    pub(super) fn transition_drag_over(&mut self, track: usize, x: f32, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let Some(tr) = seq.tracks.get(track) else { return };
        let near = cuts(tr)
            .map(|(c, cut)| (c, (self.x_of(cut) - x).abs()))
            .filter(|(_, d)| *d <= SNAP_PX)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(c, _)| c);
        let ghost = match near {
            Some(clip) => TransGhost::AtCut { track, clip },
            None => TransGhost::Away { track, x },
        };
        if self.trans_ghost.get() != Some(ghost) {
            self.trans_ghost.set(Some(ghost));
            cx.notify();
        }
    }

    /// A transition let go over `track`: placed on the cut it was shown at (replacing one
    /// there), one step. Whether it was a transition.
    pub(super) fn transition_drop(&mut self, track: usize, look: grids::Look, cx: &mut Context<Self>) -> bool {
        let grids::Look::Transition(kind) = look else { return false };
        let ghost = self.trans_ghost.take();
        let Some(kind) = kind else { return true };
        match ghost {
            Some(TransGhost::AtCut { track: t, clip }) if t == track => {
                self.change(
                    |s| {
                        let before = s.before(clip).map_or(0, Clip::len_ms);
                        if let Some(c) = s.clip_mut(clip) {
                            let after = c.len_ms();
                            let mut tn = c.transition.unwrap_or(Transition::new(kind, 500));
                            tn.kind = kind;
                            tn.duration_ms = tn.duration_ms.clamp(100, tn.longest(before, after));
                            c.transition = Some(tn);
                        }
                    },
                    cx,
                );
                self.pick_transition(clip);
            }
            _ => {
                self.note = Some("Drop on a cut between two clips.".into());
                cx.notify();
            }
        }
        true
    }

    /// What a held transition shows on `track`'s lane: its shape at the cut with the cut red, or
    /// where it can go.
    pub(super) fn transition_ghost(&self, track: usize, top: f32, height: f32) -> Option<AnyElement> {
        match self.trans_ghost.get()? {
            TransGhost::AtCut { track: t, clip } if t == track => {
                let s = self.seq()?;
                let c = s.clip(clip)?;
                let tn = c.transition.unwrap_or(Transition::new(TransitionKind::Crossfade, 500));
                let (a, b) = tn.window(c.start_ms);
                let cut = self.x_of(c.start_ms);
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .child(div().absolute().left(px(cut - 1.0)).top_0().bottom_0().w(px(2.)).bg(tok::live()))
                        .child(
                            div()
                                .absolute()
                                .left(px(self.x_of(a)))
                                .w(px((self.x_of(b) - self.x_of(a)).max(14.0)))
                                .top(px(top))
                                .h(px(height.max(12.0)))
                                .rounded(px(6.))
                                .bg(rgba(0x14141873))
                                .border_1()
                                .border_dashed()
                                .border_color(rgba(0xFFFFFFB0)),
                        )
                        .into_any_element(),
                )
            }
            TransGhost::Away { track: t, x } if t == track => Some(
                div()
                    .absolute()
                    .left(px(x + 12.0))
                    .top(px(4.))
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.))
                    .bg(tok::bg_raised())
                    .border_1()
                    .border_color(tok::border_strong())
                    .text_size(px(11.))
                    .text_color(tok::text_secondary())
                    .whitespace_nowrap()
                    .child("Drop on a cut between two clips")
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// The clips' body on a lane `base_h` tall: where a transition block sits (top, height).
    pub(super) fn transition_body(base_h: f32) -> (f32, f32) {
        (3.0 + 2.0 + CLIP_HEAD + 3.0, base_h - 6.0 - 4.0 - CLIP_HEAD - 6.0)
    }
}

/// The cuts on a picture track: the clip after each, and the cut's time.
fn cuts(t: &Track) -> impl Iterator<Item = (Id, u64)> + '_ {
    let ok = t.kind == TrackKind::Video && !t.captions && !t.locked;
    t.clips.windows(2).filter(move |w| ok && w[0].end_ms() == w[1].start_ms).map(|w| (w[1].id, w[1].start_ms))
}
