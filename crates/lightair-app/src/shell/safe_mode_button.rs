//! The title bar's Safe mode button, for as long as Lightair runs without plugins (safe_mode.rs),
//! and its popover: what's off, and Restart normally.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use parking_lot::Mutex;

use super::StudioWindow;
use crate::ui::{self, tok};

/// The button's width in the title bar's bookkeeping of what fits.
pub(super) const WIDTH: f32 = 104.;

static OPEN: AtomicBool = AtomicBool::new(false);
/// When a click outside closed it (the click on the button that closed it doesn't open it again).
static CLOSED: Mutex<Option<Instant>> = Mutex::new(None);

impl StudioWindow {
    /// The button, with its popover while it's open.
    pub(super) fn safe_mode_control(&self, cx: &mut Context<Self>) -> AnyElement {
        // test hook: the popover open from the start (for a capture)
        #[cfg(feature = "test-hooks")]
        {
            static ASKED: std::sync::Once = std::sync::Once::new();
            ASKED.call_once(|| {
                if crate::secrets::hook_var("LIGHTAIR_SAFE_MODE_POPOVER").is_some() {
                    OPEN.store(true, Ordering::Relaxed);
                }
            });
        }
        let open = OPEN.load(Ordering::Relaxed);
        let button = div()
            .id("safe-mode")
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(tok::warn())
            .bg(tok::warn().opacity(if open { 0.2 } else { 0.12 }))
            .hover(|d| d.bg(tok::warn().opacity(0.2)))
            .cursor_pointer()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tok::warn())
            .child(ui::icon("shield").size(px(14.)).text_color(tok::warn()))
            .child("Safe mode")
            .on_click(cx.listener(|_, _, _, cx| {
                if CLOSED.lock().take().is_some_and(|t| t.elapsed().as_millis() < 300) {
                    return;
                }
                OPEN.fetch_xor(true, Ordering::Relaxed);
                cx.notify();
            }));
        div().relative().child(button).when(open, |d| d.child(self.safe_mode_popover(cx))).into_any_element()
    }

    fn safe_mode_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let (effects, browsers, add_ons) = crate::safe_mode::off_counts(self.studio.read(cx).workspace());
        let row = |label: &'static str, n: usize| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.5))
                .text_color(tok::text_secondary())
                .child(ui::icon("x").flex_none().size(px(14.)).text_color(tok::text_tertiary()))
                .child(div().flex_1().child(label))
                .child(
                    div().font_family(ui::MONO).text_size(px(11.)).text_color(tok::text_tertiary()).child(if n == 0 {
                        "none".to_string()
                    } else {
                        format!("{n} off")
                    }),
                )
        };
        let card = div()
            .id("safe-mode-popover")
            .w(px(300.))
            .p_3()
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border_strong())
            .shadow_lg()
            .text_color(tok::text())
            .occlude()
            .on_mouse_down_out(cx.listener(|_, _, _, cx| {
                *CLOSED.lock() = Some(Instant::now());
                OPEN.store(false, Ordering::Relaxed);
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Safe mode"))
                    .child(ui::info(
                        "safe-mode-about",
                        "These are off while Lightair runs in safe mode. Restart normally to turn them back on.",
                    )),
            )
            .child(row("VST3 and AU effects", effects))
            .child(row("Browser sources", browsers))
            .child(row("Add-ons", add_ons))
            .child(
                div().flex().justify_end().child(
                    div()
                        .id("safe-mode-restart")
                        .h(px(28.))
                        .px_3()
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(tok::accent_primary())
                        .text_color(tok::text_inverse())
                        .hover(|d| d.opacity(0.9))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Restart normally")
                        .on_click(|_, _, cx| crate::safe_mode::restart(false, cx)),
                ),
            );
        // under the button, from its right edge
        div()
            .absolute()
            .top(px(36.))
            .right_0()
            .size_0()
            .child(
                deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(card))
                    .with_priority(1),
            )
            .into_any_element()
    }
}
