//! The note over the main window when something went wrong (crash.rs): the last launch didn't
//! end well, or the engine stopped. It floats above the status bar, so showing and dismissing it
//! moves nothing else.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::StudioWindow;
use crate::ui::{self, tok};

impl StudioWindow {
    /// The note, while there's one to show.
    pub(super) fn crash_note_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let note = crate::crash::note()?;
        let colour = if note.dismissable { tok::warn() } else { tok::error() };
        Some(
            div()
                .id("crash-note")
                .absolute()
                .right(px(12.))
                .bottom(px(36.))
                .w(px(460.))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(colour)
                .bg(tok::bg_raised())
                .shadow_lg()
                .occlude()
                .child(ui::icon("triangle-alert").flex_none().size(px(16.)).text_color(colour))
                .child(div().flex_1().min_w_0().text_size(px(12.5)).child(note.text))
                .child(
                    Button::new("crash-show-log")
                        .label("Show log")
                        .small()
                        .ghost()
                        .on_click(|_, _, _| crate::crash::reveal_note_log()),
                )
                .when(note.dismissable, |d| {
                    d.child(Button::new("crash-dismiss").label("Dismiss").small().ghost().on_click(cx.listener(
                        |_, _, _, cx| {
                            crate::crash::dismiss();
                            cx.notify();
                        },
                    )))
                })
                .into_any_element(),
        )
    }
}
