//! The countdown, the cards that ask for a permission (one at a time, when it's needed), and the
//! small notice.

use gpui_kit::*;
use lightair_platform::overlay::Frame;

use super::desk::Screen;
use super::surfaces::{self, Piece};
use super::{Ask, Notice, Quick, bar, home, look};

/// The room around a card for its shadow.
const AROUND: f64 = 26.0;

// ---------------------------------------------------------------- 3, 2, 1

const COUNT: f64 = 132.0;

/// In the middle of what's going to be recorded.
pub fn count_at(lit: Frame, s: &Screen) -> Frame {
    let side = (COUNT + 2.0 * AROUND) * s.unit;
    let x = (lit.x + (lit.w - side) / 2.0).clamp(s.frame.x, s.frame.x + s.frame.w - side);
    let y = (lit.y + (lit.h - side) / 2.0).clamp(s.frame.y, s.frame.y + s.frame.h - side);
    Frame::new(x.round(), y.round(), side, side)
}

pub struct Count {
    quick: Entity<Quick>,
}

impl Count {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Count {
        surfaces::follow(&quick, Piece::Count, cx);
        Count { quick }
    }
}

impl Render for Count {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Count);
        let left = self.quick.read(cx).count_left();
        look::piece(cx).flex().items_center().justify_center().child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(COUNT as f32))
                .rounded_full()
                .bg(rgba(0x101012E6))
                .shadow(look::shadow())
                .text_size(px(72.))
                .line_height(px(72.))
                .font_weight(FontWeight::BOLD)
                .text_color(look::white())
                .child(left.to_string()),
        )
    }
}

// ---------------------------------------------------------------- permissions

const CARD: (f64, f64) = (330.0, 118.0);

/// Over the bar: in the middle, or by Record for what Record asks.
pub fn ask_at(ask: Ask, bar: Frame, s: &Screen) -> Frame {
    let u = s.unit;
    let (w, h) = (CARD.0 * u, CARD.1 * u);
    let middle = bar.x + bar.w / 2.0;
    let x = match ask {
        // (its right edge near the bar's)
        Ask::Zooms => (middle + 411.0 * u - 10.0 * u - w).min(s.frame.x + s.frame.w - w - 12.0 * u),
        _ => middle - w / 2.0,
    };
    let y = bar::top(&bar, u) - 22.0 * u - h;
    let a = AROUND * u;
    Frame::new((x - a).round(), (y - a).round(), w + 2.0 * a, h + 2.0 * a)
}

pub struct AskCard {
    quick: Entity<Quick>,
}

impl AskCard {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> AskCard {
        surfaces::follow(&quick, Piece::Ask, cx);
        AskCard { quick }
    }

    fn on<F>(&self, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<F>
    where
        F: Fn(&mut Quick, &mut Context<Quick>) + 'static,
    {
        let quick = self.quick.clone();
        move |_, _, cx| quick.update(cx, |q, cx| f(q, cx))
    }
}

impl Render for AskCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Ask);
        let Some(ask) = self.quick.read(cx).ask else { return look::piece(cx) };
        let (title, line) = match ask {
            Ask::Screen => ("Let Lightair see your screen", "Turn it on in System Settings, then come back."),
            Ask::ScreenLater => {
                ("Let Lightair see your screen", "macOS restarts Lightair for this. Do it after the show.")
            }
            Ask::Zooms => ("Zoom in where you click?", "Turn on Input Monitoring in System Settings."),
        };
        let buttons = div().flex().justify_end().gap(px(8.));
        let open = "Open System Settings";
        let buttons = match ask {
            Ask::Screen => buttons
                .child(look::button("quick-ask-open", open, true).on_click(self.on(|q, cx| q.settings("screen", cx)))),
            Ask::ScreenLater => {
                buttons.child(look::button("quick-ask-ok", "OK", true).on_click(self.on(|q, cx| q.close(cx))))
            }
            Ask::Zooms => buttons
                .child(look::button("quick-ask-not", "Not now", false).on_click(self.on(|q, cx| q.no_zooms(cx))))
                .child(look::button("quick-ask-open", open, true).on_click(self.on(|q, cx| q.settings("input", cx)))),
        };
        look::piece(cx).p(px(AROUND as f32)).child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .justify_between()
                .p(px(16.))
                .rounded(px(14.))
                .bg(look::raised())
                .border_1()
                .border_color(look::line())
                .shadow(look::shadow())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(15.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(div().whitespace_nowrap().text_color(look::text_quiet()).child(line)),
                )
                .child(buttons),
        )
    }
}

// ---------------------------------------------------------------- a notice

const NOTICE: f64 = 330.0;
/// From the display's edges.
const EDGE: f64 = 18.0;

/// At the bottom left, where the card is to be; beside the icon for what's about it.
pub fn notice_at(n: Option<&Notice>, s: &Screen) -> Frame {
    let u = s.unit;
    let tall = n.is_some_and(|n| n.detail.as_ref().is_some_and(|d| d.chars().count() > 44));
    let (w, h) = (NOTICE * u, if tall { 76.0 } else { 58.0 } * u);
    let icon = surfaces::icon_place().filter(|i| i.overlaps(&s.frame));
    let (x, y) = match n {
        Some(n) if n.by_icon && !cfg!(windows) => {
            let x = icon.map_or(s.work.x + s.work.w - w - EDGE * u, |i| i.x + i.w / 2.0 - w / 2.0);
            (x.min(s.work.x + s.work.w - w - EDGE * u), s.work.y + 10.0 * u)
        }
        Some(n) if n.by_icon => (s.work.x + s.work.w - w - EDGE * u, s.work.y + s.work.h - h - EDGE * u),
        _ => (s.work.x + EDGE * u, s.work.y + s.work.h - h - EDGE * u),
    };
    let a = AROUND * u;
    Frame::new((x - a).round(), (y - a).round(), w + 2.0 * a, h + 2.0 * a)
}

pub struct NoticeCard {
    quick: Entity<Quick>,
}

impl NoticeCard {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> NoticeCard {
        surfaces::follow(&quick, Piece::Notice, cx);
        NoticeCard { quick }
    }
}

impl Render for NoticeCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Notice);
        let Some(n) = self.quick.read(cx).notice.clone() else { return look::piece(cx) };
        let (close, show) = (self.quick.clone(), self.quick.clone());
        let icon = match (n.warn, n.by_icon) {
            (true, _) => look::icon("triangle-alert", 16., look::amber()).into_any_element(),
            (_, true) => look::icon("info", 16., look::text_quiet()).into_any_element(),
            _ => look::icon("circle-check", 16., look::green()).into_any_element(),
        };
        let mut card = div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(14.))
            .pr(px(8.))
            .rounded(px(13.))
            .bg(look::bar())
            .border_1()
            .border_color(look::line())
            .shadow(look::shadow())
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(n.title.clone()))
                    .children(n.detail.clone().map(|d| {
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(look::text_quiet())
                            .line_clamp(2)
                            .child(d)
                    })),
            );
        if n.show {
            card = card.child(look::button("quick-notice-show", "Show", false).h(px(30.)).px(px(12.)).on_click(
                move |_, _, cx| {
                    let last = show.update(cx, |q, cx| {
                        q.hush(cx);
                        q.kept.last.clone()
                    });
                    match last {
                        Some(last) => home::show_recording(&last, cx),
                        None => home::show_library(cx),
                    }
                },
            ));
        }
        card = card.child(
            div()
                .id("quick-notice-close")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(look::chosen()))
                .child(look::icon("x", 13., look::text_quiet()))
                .on_click(move |_, _, cx| close.update(cx, |q, cx| q.hush(cx))),
        );
        look::piece(cx).p(px(AROUND as f32)).child(card)
    }
}
