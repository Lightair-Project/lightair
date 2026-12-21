//! The lanes tray (canvas board "Lanes tray"): the Zoom, Keys, Layouts and Pointer lanes under
//! one bar between the ruler and the tracks. The bar says what the lanes hold; a click on it, or
//! ⌥L, folds them all into it (their height eases to nothing, no fade: the tracks move up with
//! it) or unfolds them. Folded is remembered per project (the preferences' `lanes_folded`).
//! Folded isn't off: the lanes still play; each lane's own eye switches it off. Markers stay on
//! the ruler.

use std::cell::Cell;
use std::time::Instant;

use super::*;
use crate::ui::motion::Eased;

/// The bar's height.
pub(super) const TRAY_BAR_H: f32 = 22.0;

/// The tray's state: which projects have it folded, and its lanes' shown height easing.
pub struct LanesTray {
    folded: Vec<String>,
    shown: Cell<Option<Eased>>,
}

impl Default for LanesTray {
    fn default() -> Self {
        LanesTray { folded: crate::prefs::load_from(&crate::prefs::path()).editor.lanes_folded, shown: Cell::new(None) }
    }
}

impl EditSession {
    fn tray_key(&self) -> Option<String> {
        self.project.as_ref().map(|p| p.id.to_string())
    }

    /// The open project's lanes are folded into the bar.
    pub(super) fn lanes_folded(&self) -> bool {
        self.tray_key().is_some_and(|k| self.lanes_tray.folded.contains(&k))
    }

    /// The lanes' full height (each one the timeline shows now).
    fn lanes_natural_h(&self) -> f32 {
        (if self.has_zoomable() { zooms::ZOOM_H } else { 0.0 })
            + if self.has_keys_lane() { keys_lane::KEYS_H } else { 0.0 }
            + if self.has_layouts_lane() { layouts::LAYOUT_H } else { 0.0 }
            + if self.has_pointer_lane() { pointer_lane::POINTER_H } else { 0.0 }
    }

    /// The lanes' height as shown now (easing while it folds or unfolds), and whether it's still
    /// moving.
    fn lanes_shown_h(&self) -> (f32, bool) {
        let now = Instant::now();
        let target = if self.lanes_folded() { 0.0 } else { self.lanes_natural_h() };
        let mut eased = self.lanes_tray.shown.get().unwrap_or(Eased::new(target));
        let h = eased.toward(target, now);
        self.lanes_tray.shown.set(Some(eased));
        (h, eased.moving(now))
    }

    /// The bar and its lanes' shown height together: where the tracks start under the ruler.
    pub(super) fn tray_h(&self) -> f32 {
        if self.lanes_natural_h() <= 0.0 && !self.lanes_tray.shown.get().is_some_and(|e| e.moving(Instant::now())) {
            return 0.0;
        }
        TRAY_BAR_H + self.lanes_shown_h().0
    }

    /// Folds the lanes into the bar, or unfolds them (⌥L, a click on the bar).
    pub(super) fn toggle_lanes_tray(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.tray_key() else { return };
        if let Some(i) = self.lanes_tray.folded.iter().position(|k| *k == key) {
            self.lanes_tray.folded.remove(i);
        } else {
            self.lanes_tray.folded.push(key);
        }
        let path = crate::prefs::path();
        let mut prefs = crate::prefs::load_from(&path);
        prefs.editor.lanes_folded = self.lanes_tray.folded.clone();
        let _ = crate::prefs::save_to(&path, &prefs);
        cx.notify();
    }

    /// What the lanes hold, for the bar: "⌕ Zoom 4 · ⌨ Keys · ▦ Layouts 2 · ➤ Pointer".
    fn lanes_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.has_zoomable() {
            let n = self.zooms().len();
            parts.push(if n > 0 { format!("⌕ Zoom {n}") } else { "⌕ Zoom".into() });
        }
        if self.has_keys_lane() {
            parts.push("⌨ Keys".into());
        }
        if self.has_layouts_lane() {
            let n = self.seq().map_or(0, |s| s.layouts.len());
            parts.push(if n > 0 { format!("▦ Layouts {n}") } else { "▦ Layouts".into() });
        }
        if self.has_pointer_lane() {
            parts.push("➤ Pointer".into());
        }
        parts.join(" · ")
    }

    /// The tray: its bar, then the lanes (`lanes`, in order) at their shown height. None when
    /// there are no lanes.
    pub(super) fn lanes_tray(&self, lanes: Vec<Div>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (shown, moving) = self.lanes_shown_h();
        if lanes.is_empty() && !moving {
            return None;
        }
        let folded = self.lanes_folded();
        let bar = div()
            .id("ed-lanes-bar")
            .flex()
            .items_center()
            .gap_2()
            .h(px(TRAY_BAR_H))
            .flex_none()
            .px_2()
            .border_b_1()
            .border_color(tok::border())
            .bg(tok::bg_panel())
            .cursor_pointer()
            .text_size(px(11.))
            .child(
                ui::icon(if folded { "chevron-right" } else { "chevron-down" }).size(px(12.)).text_color(tok::text()),
            )
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child("Lanes"))
            .child(div().min_w_0().truncate().text_color(tok::text_tertiary()).child(self.lanes_summary()))
            .child(div().flex_1())
            .child(div().flex_none().text_color(tok::text_tertiary()).child(if folded {
                "show ⌥L"
            } else {
                "hide ⌥L"
            }))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_lanes_tray(cx)));
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .child(bar)
                // the lanes, pinned to the tray's top, cut off at the shown height as it folds
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .h(px(shown))
                        .overflow_hidden()
                        .child(div().absolute().top_0().left_0().right_0().flex().flex_col().children(lanes)),
                )
                .child(crate::ui::motion::ticking(moving))
                .into_any_element(),
        )
    }
}
