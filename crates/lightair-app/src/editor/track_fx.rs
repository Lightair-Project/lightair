//! A video track's own effects and filter (docs/plans/editor-parity.md, D8): on every clip of
//! the track, after each clip's own. Put on from the track header's ✦ menu, or by dragging an
//! effect or filter from the Looks panel onto the track header.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_render::sequence::{ClipEffect, Filter, Track};

use super::EditSession;
use super::grids::Look;
use crate::ui;

impl EditSession {
    /// A look dropped on a track header: an effect toggled on the track, or its filter set.
    pub(super) fn apply_track_look(&mut self, track: usize, look: Look, cx: &mut Context<Self>) {
        match look {
            Look::Filter(i) => {
                let f = Filter::PRESETS[i].1;
                self.change(
                    |s| {
                        if let Some(t) = s.tracks.get_mut(track) {
                            t.filter = f;
                        }
                    },
                    cx,
                );
            }
            Look::Effect(kind) => self.toggle_track_effect(track, kind, cx),
            Look::Transition(_) | Look::Frame(_) => {}
        }
    }

    fn toggle_track_effect(&mut self, track: usize, kind: &'static str, cx: &mut Context<Self>) {
        let settings = lightair_model::catalog::def(kind).map(|d| d.defaults()).unwrap_or_default();
        self.change(
            |s| {
                let Some(t) = s.tracks.get_mut(track) else { return };
                if t.effects.iter().any(|e| e.kind == kind) {
                    t.effects.retain(|e| e.kind != kind);
                } else {
                    t.effects.push(ClipEffect::new(kind, settings));
                }
            },
            cx,
        );
    }

    /// The track header's ✦: lit when the track has effects or a filter; its menu lists them
    /// (a click switches one off or on), adds more, sets the filter, or clears it all.
    pub(super) fn track_fx_button(&self, ti: usize, track: &Track, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let lit = !track.effects.is_empty() || !track.filter.is_none();
        let effects: Vec<(lightair_model::Id, String, bool)> = track
            .effects
            .iter()
            .map(|e| (e.id, lightair_model::catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string()), e.on))
            .collect();
        let filter = track.filter;
        let me = cx.entity().downgrade();
        let tip = if lit {
            let mut names: Vec<String> = effects.iter().map(|e| e.1.clone()).collect();
            if !filter.is_none() {
                names.push(
                    Filter::PRESETS.iter().find(|p| p.1 == filter).map_or("a filter".to_string(), |p| p.0.to_string()),
                );
            }
            format!("On the whole track: {}", names.join(", "))
        } else {
            "Effects and a filter on the whole track".to_string()
        };
        let button = Button::new(("ed-tr-fx", ti))
            .icon(ui::icon("sparkles"))
            .ghost()
            .xsmall()
            .tooltip(tip)
            .dropdown_menu(move |mut menu, window, cx| {
                if !effects.is_empty() {
                    menu = menu.label("On this track");
                    for (eid, name, on) in &effects {
                        let (me, eid) = (me.clone(), *eid);
                        menu = menu.item(PopupMenuItem::new(name.clone()).checked(*on).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.change(
                                    |s| {
                                        if let Some(e) = s
                                            .tracks
                                            .get_mut(ti)
                                            .and_then(|t| t.effects.iter_mut().find(|e| e.id == eid))
                                        {
                                            e.on = !e.on;
                                        }
                                    },
                                    cx,
                                )
                            });
                        }));
                    }
                    menu = menu.separator();
                }
                let me_add = me.clone();
                menu = menu.submenu("Add Effect", window, cx, move |mut sub, _, _| {
                    for d in lightair_render::thumbs::effects() {
                        let (me, kind) = (me_add.clone(), d.kind);
                        sub = sub.item(PopupMenuItem::new(d.name).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.toggle_track_effect(ti, kind, cx));
                        }));
                    }
                    sub
                });
                let me_filter = me.clone();
                menu = menu.submenu("Filter", window, cx, move |mut sub, _, _| {
                    for (i, (name, f)) in Filter::PRESETS.iter().enumerate() {
                        let me = me_filter.clone();
                        sub = sub.item(PopupMenuItem::new(*name).checked(*f == filter).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| this.apply_track_look(ti, Look::Filter(i), cx));
                        }));
                    }
                    sub
                });
                if !effects.is_empty() || !filter.is_none() {
                    let me = me.clone();
                    menu = menu.separator().item(PopupMenuItem::new("Clear the Track's Effects").on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.change(
                                    |s| {
                                        if let Some(t) = s.tracks.get_mut(ti) {
                                            t.effects.clear();
                                            t.filter = Filter::default();
                                        }
                                    },
                                    cx,
                                )
                            });
                        },
                    ));
                }
                menu
            });
        // lit: a dot on it
        div().relative().child(button).when(lit, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(crate::ui::tok::accent_primary()),
            )
        })
    }
}
