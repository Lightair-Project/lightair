//! A guest's row in Layers: their name with their state under it (asking to join, on air,
//! struggling, can't connect, left, and "Not recording on their side" while the show records but
//! they don't), and the state's dot at the right. Their upload's progress is in the window's footer, all guests' together.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Source;

use super::{Look, State};
use crate::ui::{self, tok};

/// A guest row's height (two lines).
pub(in crate::shell) const ROW_H: f32 = 40.0;

/// The name (as Layers draws it, `name`) with the guest's state under it.
pub(in crate::shell) fn row_label(name: AnyElement, source: &Source) -> AnyElement {
    let look = Look::of(source);
    let colour = match look.state {
        _ if look.not_recording().is_some() => tok::warn(),
        State::CantConnect => tok::error(),
        State::Asking | State::Struggling | State::Reconnecting => tok::warn(),
        _ => tok::text_tertiary(),
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(div().flex().min_w_0().child(name))
        .child(div().min_w_0().truncate().text_size(px(11.)).text_color(colour).child(look.line()))
        .into_any_element()
}

/// At the row's right: the state's dot (REC isn't shown: while the show records every guest
/// records on their side; the exception is said in the state line).
pub(in crate::shell) fn row_marks(source: &Source, i: usize) -> AnyElement {
    let look = Look::of(source);
    let dot = look.colour();
    let line = look.line_long();
    div()
        .id(("guest-marks", i))
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .map(|d| match look.state {
            State::CantConnect => d.child(ui::icon("circle-x").size(px(13.)).text_color(tok::error())),
            _ => d.child(div().size(px(7.)).rounded_full().bg(dot)),
        })
        .tooltip(ui::tip(line))
        .into_any_element()
}
