//! The frame the Editor's small sheets share (Proxies, Collect files, Versions): a dimmed
//! window, a card with a title and close button, a body and a footer. Escape closes it.

use super::*;

/// A row of a sheet: a name on the left (with an optional ⓘ), the control on the right.
pub(super) fn sheet_row(name: &'static str, hint: Option<&'static str>, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(30.))
        .child(
            div()
                .flex_none()
                .w(px(104.))
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.))
                .text_color(tok::text_secondary())
                .child(name)
                .children(hint.map(|h| ui::info(SharedString::from(format!("ed-sheet-{name}")), h))),
        )
        .child(div().flex().flex_1().min_w_0().child(control))
}

impl EditSession {
    /// `body` and `footer` in a card titled `title`, closed by `close`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn sheet(&self, id: &'static str, title: &'static str, width: f32, body: impl IntoElement, footer: impl IntoElement, close: fn(&mut EditSession, &mut Context<EditSession>), cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.6))
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
            .child(
                div()
                    .id(id)
                    .flex()
                    .flex_col()
                    .w(px(width))
                    .max_h(relative(0.9))
                    .overflow_hidden()
                    .rounded(px(12.))
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong())
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            close(this, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(48.))
                            .px_5()
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().flex_1())
                            .child(ui::icon_button(SharedString::from(format!("{id}-x")), "x", tok::text_tertiary()).on_click(cx.listener(move |this, _, _, cx| close(this, cx)))),
                    )
                    .child(div().flex().flex_col().gap_2().px_5().pb_3().min_h_0().child(body))
                    .child(div().flex().items_center().justify_end().gap_2().px_5().py_3().border_t_1().border_color(tok::border()).child(footer)),
            )
            .into_any_element()
    }
}

/// "640 MB", "18.4 GB".
pub(super) fn bytes(n: u64) -> String {
    let n = n as f64;
    if n >= 1e9 { format!("{:.1} GB", n / 1e9) } else if n >= 1e6 { format!("{:.0} MB", n / 1e6) } else { format!("{:.0} KB", n / 1e3) }
}
