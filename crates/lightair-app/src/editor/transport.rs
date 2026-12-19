//! The player's transport (docs/editor-ui.md): in, to the start, back a frame, play, forward a
//! frame, to the end, out, and loop; and the in and out marks themselves, shaded on the ruler.
//! An export with marks set takes what's between them unless told otherwise.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::commands::Cmd;
use super::{EditSession, HEADER_W, RULER_H};
use crate::ui::{self, tok};

impl EditSession {
    /// The in mark (kept with the canvas: `Sequence.range`, its start; none when at 0).
    pub(super) fn mark_in(&self) -> Option<u64> {
        self.seq()?.range.map(|r| r.0).filter(|a| *a > 0)
    }

    /// The out mark (`Sequence.range`, its end; none when open-ended).
    pub(super) fn mark_out(&self) -> Option<u64> {
        self.seq()?.range.map(|r| r.1).filter(|b| *b != u64::MAX)
    }

    /// The in (or out) mark at the playhead; again where it is, it goes. Kept with the canvas
    /// (an undo step).
    pub(super) fn set_mark(&mut self, inward: bool, cx: &mut Context<Self>) {
        let t = self.playhead;
        let (mut a, mut b) = (self.mark_in(), self.mark_out());
        let mark = if inward { &mut a } else { &mut b };
        *mark = if *mark == Some(t) { None } else { Some(t) };
        // an out before the in (or the other way): the other goes
        if let (Some(x), Some(y)) = (a, b)
            && y <= x
        {
            if inward {
                b = None;
            } else {
                a = None;
            }
        }
        let range = (a.is_some() || b.is_some()).then(|| (a.unwrap_or(0), b.unwrap_or(u64::MAX)));
        self.change(|s| s.range = range, cx);
    }

    /// The transport under the player.
    pub(super) fn transport(&self, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, icon: &'static str, cmd: Cmd, cx: &mut Context<Self>| {
            ui::icon_button(id, icon, tok::text_secondary())
                .tooltip(ui::tip(Self::tip_for(cmd)))
                .on_click(cx.listener(move |this, _, _, cx| this.run(cmd, cx)))
        };
        let mark = |id: &'static str, label: &'static str, on: bool, cmd: Cmd, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .font_family(crate::ui::MONO)
                .text_size(px(14.))
                .text_color(if on { tok::text() } else { tok::text_secondary() })
                .when(on, |d| d.bg(tok::bg_selected()))
                .hover(|d| d.bg(tok::bg_raised()))
                .child(label)
                .tooltip(ui::tip(Self::tip_for(cmd)))
                .on_click(cx.listener(move |this, _, _, cx| this.run(cmd, cx)))
        };
        // (shuttling with J/K/L counts: the button pauses it)
        let playing = self.playing.is_some() || self.shuttle.is_some();
        div()
            .flex()
            .items_center()
            .gap_0p5()
            .child(mark("ed-mark-in", "[", self.mark_in().is_some(), Cmd::MarkIn, cx))
            .child(button("ed-to-start", "skip-back", Cmd::Start, cx))
            .child(button("ed-frame-back", "chevron-left", Cmd::FrameBack, cx))
            .child(
                div()
                    .id("ed-play")
                    .mx_1()
                    .size(px(34.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .bg(tok::text())
                    .child(ui::icon(if playing { "pause" } else { "play" }).size(px(16.)).text_color(tok::bg_app()))
                    .tooltip(ui::tip(Self::tip_for(Cmd::Play)))
                    .on_click(cx.listener(|this, _, _, cx| this.play(cx))),
            )
            .child(button("ed-frame-forward", "chevron-right", Cmd::FrameForward, cx))
            .child(button("ed-to-end", "skip-forward", Cmd::End, cx))
            .child(mark("ed-mark-out", "]", self.mark_out().is_some(), Cmd::MarkOut, cx))
            .child(div().w(px(1.)).h(px(18.)).mx_1().bg(tok::border()))
            .child(
                ui::icon_button("ed-loop", "repeat", if self.looping { tok::text() } else { tok::text_tertiary() })
                    .when(self.looping, |d| d.bg(tok::bg_selected()))
                    .tooltip(ui::tip("Loop"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.looping = !this.looping;
                        cx.notify();
                    })),
            )
    }

    /// In and out on the timeline: the range between them shaded under the ruler, a bracket at
    /// each.
    pub(super) fn marks_overlay(&self) -> Option<AnyElement> {
        if self.mark_in().is_none() && self.mark_out().is_none() {
            return None;
        }
        let end = self.seq().map_or(0, |s| s.duration_ms());
        let a = HEADER_W + self.x_of(self.mark_in().unwrap_or(0));
        let b = HEADER_W + self.x_of(self.mark_out().unwrap_or(end));
        let (a, b) = (a.max(HEADER_W), b.max(HEADER_W));
        let bracket = |x: f32, left: bool| {
            div()
                .absolute()
                .top(px(2.))
                .left(px(if left { x } else { x - 7.0 }))
                .w(px(7.))
                .h(px(RULER_H - 4.0))
                .border_color(rgb(0x60A5FA))
                .border_t_2()
                .border_b_2()
                .when(left, |d| d.border_l_2())
                .when(!left, |d| d.border_r_2())
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(a))
                        .w(px((b - a).max(0.0)))
                        .h(px(RULER_H))
                        .bg(rgba(0x60A5FA30)),
                )
                .when(self.mark_in().is_some(), |d| d.child(bracket(a, true)))
                .when(self.mark_out().is_some(), |d| d.child(bracket(b, false)))
                .into_any_element(),
        )
    }
}
