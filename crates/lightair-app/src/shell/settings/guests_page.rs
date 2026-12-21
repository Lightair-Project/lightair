//! Settings › Guests: everything works with nothing set here (this network's join page for now,
//! direct calls, recordings to this Mac). For now only Cloudflare's relay and storage can be
//! brought (Connect Cloudflare makes both from one token); each has a Test, Ready only when it
//! worked. Keys stay in the Keychain.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::super::guests::{self as guests, store};
use super::{StudioWindow, chip_lit, group, pages, row, row_status};
use crate::ui::{self, tok};

/// A row of choices that run a closure: (label, chosen, available).
fn choices(
    id: &'static str,
    options: Vec<(&'static str, bool, bool)>,
    pick: impl Fn(&mut StudioWindow, usize, &mut Window, &mut Context<StudioWindow>) + 'static,
    cx: &mut Context<StudioWindow>,
) -> AnyElement {
    let pick = std::rc::Rc::new(pick);
    let mut row = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
    for (i, (label, on, enabled)) in options.into_iter().enumerate() {
        let eid = ElementId::from((id, i));
        let (lit, moving) = chip_lit(&eid, on);
        let pick = pick.clone();
        row = row.child(
            div()
                .id(eid)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.5))
                .bg(tok::bg_selected().opacity(lit))
                .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
                .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                .when(!enabled && !on, |d| d.text_color(tok::text_tertiary()))
                .child(label)
                .child(ui::motion::ticking(moving))
                .when(!on, |d| d.on_click(cx.listener(move |this, _, window, cx| pick(this, i, window, cx)))),
        );
    }
    row.into_any_element()
}

impl StudioWindow {
    /// A Test button and what it found: running, Ready (and how), or what failed.
    fn guest_test(&self, what: &'static str, cx: &mut Context<Self>) -> Div {
        let result = self.guests_ui.tests.get(what).cloned();
        let running = matches!(result, Some(None));
        div()
            .flex()
            .items_center()
            .gap_2()
            .when_some(result.clone().flatten(), |d, r| match r {
                Ok(how) => d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(ui::icon("circle-check").size(px(13.)).text_color(tok::ok()))
                        .child(div().text_size(px(11.5)).text_color(tok::ok()).child(format!("Ready · {how}"))),
                ),
                Err(_) => d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(ui::icon("circle-x").size(px(13.)).text_color(tok::error()))
                        .child(div().text_size(px(11.5)).text_color(tok::error()).child("Failed")),
                ),
            })
            .child(
                Button::new(("guest-test", what.len()))
                    .label(if running { "Testing…" } else { "Test" })
                    .xsmall()
                    .outline()
                    .disabled(running)
                    .on_click(cx.listener(move |this, _, _, cx| this.test_guest_setting(what, cx))),
            )
    }

    /// What a failed Test said, in words, with Try again.
    fn guest_test_failure(&self, what: &'static str, cx: &mut Context<Self>) -> Option<Div> {
        let Some(Some(Err(why))) = self.guests_ui.tests.get(what).cloned() else { return None };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(11.))
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(tok::error().opacity(0.5))
                .bg(tok::error().opacity(0.08))
                .child(ui::icon("circle-x").size(px(14.)).text_color(tok::error()))
                .child(div().flex_1().min_w_0().text_size(px(12.)).child(why))
                .child(
                    Button::new(("guest-test-again", what.len()))
                        .label("Try again")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(move |this, _, _, cx| this.test_guest_setting(what, cx))),
                ),
        )
    }

    pub(super) fn guests_page(&self, cx: &mut Context<Self>) -> Div {
        let s = store::settings();
        let net = guests::network();
        let relay = guests::relay_set();
        let connected = s.account.is_some();

        // ---- calls
        let net_status = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().size(px(7.)).rounded_full().bg(match net.nat {
                lightair_host::guests::api::Nat::Checking => tok::text_tertiary(),
                lightair_host::guests::api::Nat::Strict | lightair_host::guests::api::Nat::Blocked => tok::warn(),
                _ if net.direct_calls_work() => tok::ok(),
                _ => tok::warn(),
            }))
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(short_verdict(&net)))
            .child(Button::new("guest-net-again").label("Check again").xsmall().outline().on_click(cx.listener(
                |_, _, _, cx| {
                    guests::service().recheck_network();
                    cx.notify();
                },
            )));
        let signalling = s.signalling();
        let join = choices(
            "guest-join",
            vec![
                ("lightair.app", signalling == store::Signalling::LightairApp, true),
                ("Same network only", signalling == store::Signalling::SameNetwork, true),
            ],
            |_, i, _, cx| {
                store::set_settings(|s| {
                    s.signalling =
                        Some(if i == 0 { store::Signalling::LightairApp } else { store::Signalling::SameNetwork })
                });
                guests::apply_settings();
                cx.notify();
            },
            cx,
        );
        let relay_choice = choices(
            "guest-relay",
            vec![("None", !s.relay, true), ("Cloudflare", s.relay, connected)],
            move |this, i, window, cx| {
                if i == 1 && !connected {
                    this.open_connect_cloudflare(window, cx);
                    return;
                }
                store::set_settings(|s| s.relay = i == 1);
                this.guests_ui.tests.remove("relay");
                guests::apply_settings();
                cx.notify();
            },
            cx,
        );
        let hide = div()
            .flex()
            .items_center()
            .gap_2()
            .when(!s.relay, |d| {
                d.child(div().text_size(px(11.5)).text_color(tok::text_tertiary()).child("Needs a relay"))
            })
            .child(
                ui::switch("guest-hide-default", s.hide_address && s.relay)
                    .when(!s.relay, |d| d.opacity(0.5).cursor_default())
                    .when(s.relay, |d| {
                        d.on_click(cx.listener(|_, _, _, cx| {
                            store::set_settings(|s| s.hide_address = !s.hide_address);
                            cx.notify();
                        }))
                    }),
            );
        let calls = group("Calls")
            .child(row("Your network", Some("Checked before the show and whenever your network changes. A strict network needs a relay for many guests."), net_status))
            .child(row(
                "Join page",
                Some("Where guests' links point. lightair.app works from anywhere with no warning; Same network only serves the page from this Mac, for guests on your network."),
                join,
            ))
            .child(row(
                "Relay",
                Some("Guests whose network blocks direct calls connect through it, and it hides this Mac's address. Each call gets its own login; the key stays in the Keychain."),
                div().flex().items_center().gap_2().when(s.relay, |d| d.child(self.guest_test("relay", cx))).child(relay_choice),
            ))
            .children(self.guest_test_failure("relay", cx))
            .child(row("Hide my address", Some("New invites send the call through your relay only, so guests never see this Mac's address."), hide));

        // ---- recordings
        let dest = s.dest();
        let rec_choice = choices(
            "guest-rec-dest",
            vec![("This Mac", dest == store::Dest::Mac, true), ("Cloudflare R2", dest == store::Dest::R2, s.storage)],
            move |this, i, window, cx| {
                if i == 1 && !this_storage() {
                    this.open_connect_cloudflare(window, cx);
                    return;
                }
                store::set_settings(|s| s.recordings = Some(if i == 0 { store::Dest::Mac } else { store::Dest::R2 }));
                this.guests_ui.tests.remove("storage");
                guests::apply_settings();
                cx.notify();
            },
            cx,
        );
        let mut recordings = group("Recordings").child(row(
            "Where guests' recordings go",
            Some("Each guest's browser records them at full quality and sends it. To this Mac over the call; or to your storage, so it finishes even if this Mac goes offline after the show (this Mac fetches it, then deletes it there). Your storage is the default while it's connected."),
            div().flex().items_center().gap_2().when(dest == store::Dest::R2, |d| d.child(self.guest_test("storage", cx))).child(rec_choice),
        ));
        recordings = recordings.children(self.guest_test_failure("storage", cx));
        if s.relay && !s.storage {
            recordings = recordings.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(11.))
                    .py_2()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .child(ui::icon("cloud").size(px(14.)).text_color(tok::text_secondary()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .child("Add storage too: relayed guests' recordings go straight there"),
                    )
                    .child(
                        Button::new("guest-add-storage")
                            .label("Add storage…")
                            .xsmall()
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.open_connect_cloudflare(window, cx))),
                    ),
            );
        }

        // ---- Cloudflare
        let cf_status = match (&s.account, &s.bucket, s.relay || relay) {
            (Some(_), Some(b), true) => format!("Connected · relay and {b}"),
            (Some(_), Some(b), false) => format!("Connected · {b}"),
            (Some(_), None, _) => "Connected · relay".to_string(),
            _ => "A relay and storage with one token".to_string(),
        };
        let cf_control = match connected {
            false => Button::new("guest-cf-connect")
                .label("Connect…")
                .xsmall()
                .outline()
                .on_click(cx.listener(|this, _, window, cx| this.open_connect_cloudflare(window, cx)))
                .into_any_element(),
            true => Button::new("guest-cf-disconnect")
                .label("Disconnect")
                .xsmall()
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.disconnect_cloudflare(cx)))
                .into_any_element(),
        };
        let cloudflare = group("Your own").child(row_status(
            "Cloudflare",
            &cf_status,
            "Lightair makes a relay key and an R2 bucket in your Cloudflare account, through its API, from one token you paste. The token and keys stay in the Keychain; revoke the token any time on Cloudflare.",
            cf_control,
        ));
        pages().child(calls).child(recordings).child(cloudflare)
    }
}

/// The network check in a few words (the whole verdict is in the invite sheet).
fn short_verdict(net: &lightair_host::guests::api::NetworkCheck) -> &'static str {
    use lightair_host::guests::api::Nat;
    match (net.nat, net.ipv6.is_some()) {
        (Nat::Checking, _) => "Checking…",
        (Nat::Strict | Nat::Blocked, true) => "Direct with IPv6 guests only",
        (Nat::Strict, false) => "Direct calls unreliable",
        (Nat::Blocked, false) => "Direct calls blocked",
        _ => "Direct calls work with most guests",
    }
}

/// Whether storage is connected (read when a choice is clicked).
fn this_storage() -> bool {
    store::settings().storage
}
