//! A guest's row in Layers: their name with their state under it (asking to join, on air,
//! struggling, can't connect, left and uploading), and at the right REC while their own
//! recording runs, their upload's state in small, and the state's dot.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests::api::Route;
use lightair_model::Source;

use super::{Look, State};
use crate::ui::{self, tok};

/// A guest row's height (two lines).
pub(in crate::shell) const ROW_H: f32 = 40.0;

/// The name (as Layers draws it, `name`) with the guest's state under it, and a thin bar while
/// they upload after leaving.
pub(in crate::shell) fn row_label(name: AnyElement, source: &Source) -> AnyElement {
    let look = Look::of(source);
    let uploading = (look.state == State::Left).then(|| look.uploaded()).flatten().filter(|f| *f < 1.0);
    let colour = match look.state {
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
        .when_some(uploading, |d, f| {
            d.child(
                div()
                    .mt(px(3.))
                    .h(px(2.))
                    .w_full()
                    .rounded_full()
                    .bg(tok::border_strong())
                    .child(div().h_full().w(relative(f)).rounded_full().bg(tok::text_secondary())),
            )
        })
        .into_any_element()
}

/// A compact upload state: (icon, how far while sending, colour); none while there's nothing to say
/// (the row's tooltip has it in words).
pub(super) fn upload_mark(look: &Look) -> Option<(&'static str, String, Hsla)> {
    let u = look.facts.upload.as_ref()?;
    if u.complete {
        return Some(("circle-check", String::new(), tok::ok()));
    }
    let pct = look.uploaded().map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_default();
    Some(match u.state.as_str() {
        _ if look.route() == Route::Relayed && u.state != "sending" => ("globe", String::new(), tok::text_secondary()),
        _ if u.waiting_turn => ("clock", String::new(), tok::text_secondary()),
        "sending" => ("upload", pct, tok::text()),
        "paused" => ("pause", String::new(), tok::text_secondary()),
        "after" | "waiting" => ("clock", String::new(), tok::text_secondary()),
        "done" => ("circle-check", String::new(), tok::ok()),
        _ => return None,
    })
}

/// At the row's right: REC while their own recording runs, the upload's state, the dot.
pub(in crate::shell) fn row_marks(source: &Source, i: usize) -> AnyElement {
    let look = Look::of(source);
    let recording = look.facts.report.as_ref().is_some_and(|r| r.recording["state"].as_str() == Some("recording"));
    let mark = upload_mark(&look);
    let dot = look.colour();
    let line = look.line_long();
    div()
        .id(("guest-marks", i))
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .when(recording, |d| {
            d.child(div().text_size(px(9.5)).font_weight(FontWeight::BOLD).text_color(tok::live()).child("REC"))
        })
        // (while their recording runs too, the upload's icon alone: the name keeps its room)
        .when_some(
            mark.map(|(i, w, c)| (i, if recording { String::new() } else { w }, c)),
            |d, (icon, words, colour)| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(ui::icon(icon).size(px(12.)).text_color(colour))
                        .when(!words.is_empty(), |d| {
                            d.child(div().text_size(px(10.5)).text_color(colour).child(words))
                        }),
                )
            },
        )
        .map(|d| match look.state {
            State::CantConnect => d.child(ui::icon("circle-x").size(px(13.)).text_color(tok::error())),
            _ => d.child(div().size(px(7.)).rounded_full().bg(dot)),
        })
        .tooltip(ui::tip(line))
        .into_any_element()
}
