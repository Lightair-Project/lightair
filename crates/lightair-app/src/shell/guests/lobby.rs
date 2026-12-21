//! The lobby: a card for each guest asking to join, with their name, when they asked and from
//! where (the country lightair.app saw their address in, when it says), and a warning when the
//! name isn't the one invited (the link may have been passed on). Admit or Decline.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Source;

use super::{Look, State, StudioWindow, avatar, service};
use crate::ui::{self, tok};

/// "Just now", "2 min ago", "1 h ago".
pub(super) fn ago(at_ms: u64) -> String {
    let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
    let s = now.saturating_sub(at_ms) / 1000;
    match s {
        0..60 => "Just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        _ => format!("{} h ago", s / 3600),
    }
}

/// A country's name from its two letters (the common ones), else the letters.
pub(super) fn country(code: &str) -> String {
    const NAMES: &[(&str, &str)] = &[
        ("AR", "Argentina"),
        ("AT", "Austria"),
        ("AU", "Australia"),
        ("BE", "Belgium"),
        ("BR", "Brazil"),
        ("CA", "Canada"),
        ("CH", "Switzerland"),
        ("CL", "Chile"),
        ("CN", "China"),
        ("CO", "Colombia"),
        ("CZ", "Czechia"),
        ("DE", "Germany"),
        ("DK", "Denmark"),
        ("EG", "Egypt"),
        ("ES", "Spain"),
        ("FI", "Finland"),
        ("FR", "France"),
        ("GB", "the United Kingdom"),
        ("GR", "Greece"),
        ("HK", "Hong Kong"),
        ("HU", "Hungary"),
        ("ID", "Indonesia"),
        ("IE", "Ireland"),
        ("IL", "Israel"),
        ("IN", "India"),
        ("IT", "Italy"),
        ("JP", "Japan"),
        ("KE", "Kenya"),
        ("KR", "South Korea"),
        ("MX", "Mexico"),
        ("MY", "Malaysia"),
        ("NG", "Nigeria"),
        ("NL", "the Netherlands"),
        ("NO", "Norway"),
        ("NZ", "New Zealand"),
        ("PE", "Peru"),
        ("PH", "the Philippines"),
        ("PK", "Pakistan"),
        ("PL", "Poland"),
        ("PT", "Portugal"),
        ("RO", "Romania"),
        ("SA", "Saudi Arabia"),
        ("SE", "Sweden"),
        ("SG", "Singapore"),
        ("TH", "Thailand"),
        ("TR", "Türkiye"),
        ("TW", "Taiwan"),
        ("UA", "Ukraine"),
        ("AE", "the United Arab Emirates"),
        ("US", "the United States"),
        ("VN", "Vietnam"),
        ("ZA", "South Africa"),
    ];
    NAMES.iter().find(|(c, _)| *c == code).map_or_else(|| code.to_string(), |(_, n)| n.to_string())
}

/// Whether the name a guest typed isn't the one they were invited as (neither's first word is in
/// the other).
pub(super) fn other_name(typed: &str, invited: &str) -> bool {
    let first = |s: &str| s.split_whitespace().next().unwrap_or("").to_lowercase();
    let (t, i) = (typed.to_lowercase(), invited.to_lowercase());
    let (ft, fi) = (first(typed), first(invited));
    !(ft.is_empty() || fi.is_empty() || t.contains(&fi) || i.contains(&ft) || invited.starts_with("Guest"))
}

impl StudioWindow {
    /// One guest's lobby card: who's asking, when, from where; Decline and Admit.
    pub(super) fn lobby_card(&self, source: &Source, look: &Look, i: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = source.id.to_string();
        let report = look.facts.report.clone().unwrap_or_default();
        let other = other_name(&look.who, &source.name);
        let who = if other { format!("\u{201C}{}\u{201D}", look.who) } else { look.who.clone() };
        let mut when = Vec::new();
        if other {
            let first = source.name.split_whitespace().next().unwrap_or(&source.name);
            when.push(format!("On {first}'s link"));
        }
        if report.knocked_at > 0 {
            when.push(ago(report.knocked_at));
        }
        if let Some(c) = &report.country {
            when.push(format!("from {}", country(c)));
        }
        let (k1, k2) = (key.clone(), key);
        div()
            .id(("guest-lobby", i))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(10.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(tok::border_strong())
            .child(
                div().flex().items_center().gap_2p5().child(avatar(&look.who, 30.)).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{who} is asking to join")),
                        )
                        .when(!when.is_empty(), |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_secondary())
                                    .child(when.join(" · ")),
                            )
                        }),
                ),
            )
            .when(other, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(ui::icon("triangle-alert").size(px(12.)).text_color(tok::warn()))
                        .child(div().text_size(px(11.5)).text_color(tok::warn()).child("Not the name you invited")),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(Button::new(("lobby-decline", i)).label("Decline").small().ghost().on_click(cx.listener(
                        move |_, _, _, cx| {
                            service().decline(&k1);
                            cx.notify();
                        },
                    )))
                    .child(Button::new(("lobby-admit", i)).label("Admit").small().primary().on_click(cx.listener(
                        move |_, _, _, cx| {
                            service().admit(&k2);
                            cx.notify();
                        },
                    ))),
            )
    }

    /// The cards of everyone asking to join, in the window's corner (over everything but sheets).
    pub(super) fn lobby_cards(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let workspace = self.studio.read(cx).workspace().clone();
        let asking: Vec<(Source, Look)> = workspace
            .sources
            .values()
            .filter(|s| s.kind == super::KIND)
            .map(|s| ((**s).clone(), Look::of(s)))
            .filter(|(_, l)| l.state == State::Asking)
            .collect();
        if asking.is_empty() || self.guest_sheet.is_some() {
            return None;
        }
        let mut col = div().absolute().right(px(14.)).bottom(px(40.)).w(px(340.)).flex().flex_col().gap_2().occlude();
        // the first three; the rest are counted (each guest's row and Inspector have theirs too)
        let more = asking.len().saturating_sub(3);
        if more > 0 {
            col = col.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong())
                    .shadow_lg()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(if more == 1 {
                        "1 more is asking to join".to_string()
                    } else {
                        format!("{more} more are asking to join")
                    }),
            );
        }
        for (i, (s, l)) in asking.iter().take(3).enumerate() {
            col = col.child(self.lobby_card(s, l, i, cx).shadow_lg());
        }
        Some(col.into_any_element())
    }
}
