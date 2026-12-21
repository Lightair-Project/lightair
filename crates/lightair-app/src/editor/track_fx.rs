//! A video track's own effects and filter (docs/plans/editor-parity.md, D8): on every clip of
//! the track, after each clip's own. Put on from the Track Inspector's + Effect
//! (editor/track_ui), or by dragging an effect or filter onto the track header.

use gpui_kit::*;
use lightair_render::sequence::{ClipEffect, Filter};

use super::EditSession;
use super::grids::Look;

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

}
