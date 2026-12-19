//! Network stream (Add › Network stream; `docs/plans/network-stream.md`): the sheet that takes an
//! address (SRT, RTMP, RTSP, UDP or HLS, named as soon as it's recognised) and the Inspector's
//! Network section for the source it adds (its address, how the stream is doing, SRT's latency).
//! The source is a media source the reader plays (`lightair_host::network_stream`).

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input as TextInput;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::network_stream::{self as net, Protocol, Status};
use lightair_model::{Command, Id, Source};
use serde_json::Value;

use super::StudioWindow;
use super::add_object::AddObject;
use crate::ui::{self, tok};

/// How each network stream is doing, looked at once a second while it's drawn.
static STATUS: crate::slow::SlowMap<Id, Status> =
    crate::slow::SlowMap::new(Duration::from_secs(1), |id| net::status(*id));

impl StudioWindow {
    /// The sheet's one step: the address (with the protocol it's recognised as), then only the
    /// rows that protocol uses.
    pub(super) fn network_sheet(&self, state: &AddObject, cx: &mut Context<Self>) -> AnyElement {
        let typed = state.net_url.read(cx).value().to_string();
        let protocol = net::detect(&typed);
        let bad = !typed.trim().is_empty() && protocol.is_none();
        let changing = state.net_change.is_some();
        let latency = state.net_latency;

        let field = |label: &'static str, hint: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tok::text())
                                .child(label),
                        )
                        .child(ui::info(SharedString::from(format!("net-tip-{label}")), hint)),
                )
                .child(control)
        };

        // the address, with its protocol named in a chip at the end
        let chip = protocol.map(|p| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(2.))
                .rounded_full()
                .bg(tok::bg_app())
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(tok::text_secondary())
                .child(div().size(px(6.)).rounded_full().bg(tok::ok()))
                .child(p.name())
        });
        let address = div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(if bad { tok::error() } else { tok::border().opacity(0.) })
                    .font_family(ui::MONO)
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "enter" {
                            this.add_network_stream(window, cx);
                        }
                    }))
                    .child(TextInput::new(&state.net_url).when_some(chip, |i, chip| i.suffix(chip))),
            )
            .when(bad, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(tok::error())
                        .child("Lightair needs a stream address, such as srt://host:9000."),
                )
            });

        // SRT: latency and passphrase
        let mut seg =
            div().flex().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(tok::bg_app()).border_1().border_color(tok::border());
        for (i, (label, ms)) in net::LATENCIES.into_iter().enumerate() {
            let on = latency == ms;
            seg = seg.child(
                div()
                    .id(("net-latency", i))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(1.))
                    .h(px(44.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()))
                    .when(!on, |d| d.hover(|d| d.bg(tok::bg_raised())))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if on { tok::text() } else { tok::text_secondary() })
                            .child(label),
                    )
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!("{ms} ms")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(a) = &mut this.add_object {
                            a.net_latency = ms;
                        }
                        cx.notify();
                    })),
            );
        }
        let srt = protocol == Some(Protocol::Srt);
        let srt_rows = ui::motion::reveal("net-srt-rows", 20., srt, || {
            div()
                .flex()
                .flex_col()
                .gap_5()
                .child(field(
                    "Latency",
                    "How long Lightair waits for lost packets to be sent again. Low (80 ms) is for a wired network next door; Balanced (200 ms) suits Wi-Fi; Safe (500 ms) rides out a poor link. It adds to the delay of the picture.",
                    seg.into_any_element(),
                ))
                .child(field(
                    "Passphrase",
                    "If the sender encrypts the stream, enter the passphrase it was given.",
                    TextInput::new(&state.net_pass).into_any_element(),
                ))
        });

        div()
            .id("add-object-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .p_3()
            .gap_5()
            .child(field(
                "Address",
                "A stream's address: srt://, rtmp://, rtsp://, udp:// or the https:// address of an HLS playlist (.m3u8)",
                address.into_any_element(),
            ))
            .child(srt_rows)
            .child(div().flex_1())
            .child(
                div().flex().justify_end().child(
                    Button::new("add-network-stream")
                        .label(if changing { "Change stream" } else { "Add stream" })
                        .primary()
                        .disabled(protocol.is_none())
                        .on_click(cx.listener(|this, _, window, cx| this.add_network_stream(window, cx))),
                ),
            )
            .into_any_element()
    }

    /// Opens the sheet for an existing stream's address (the Inspector's Change).
    pub(super) fn change_network_stream(&mut self, source: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.studio.read(cx).workspace().sources.get(&source).cloned() else { return };
        self.open_network_sheet(Some(&s), window, cx);
    }

    /// Adds the stream (a new layer named for its host), or changes the address of the one being
    /// changed.
    pub(super) fn add_network_stream(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(a) = &self.add_object else { return };
        let typed = a.net_url.read(cx).value().trim().to_string();
        let Some(protocol) = net::detect(&typed) else { return };
        let (latency, pass) = (a.net_latency, a.net_pass.read(cx).value().to_string());
        let change = a.net_change;
        let settings = net::settings(&typed, latency, &pass);
        match change {
            Some(id) => {
                if let Some(old) = self.studio.read(cx).workspace().sources.get(&id) {
                    let mut merged = old.settings.clone();
                    merged["input"] = settings["input"].clone();
                    self.exec(Command::SetSourceSettings { source: id, settings: merged }, cx);
                }
            }
            None => {
                let name = net::host_of(&typed);
                // (HLS and the others carry their sound in the stream: a track for it in the mixer)
                let _ = protocol;
                self.add_placed_object(&name, "ffmpeg_source", settings, (1920.0, 1080.0), (0.5, 0.5), true, cx);
            }
        }
        self.close_add_object(window, cx);
    }

    /// The Inspector's section for a network stream: its address, how it's doing, and what its
    /// protocol lets you set.
    pub(super) fn network_section(&self, source: &Source, cx: &mut Context<Self>) -> AnyElement {
        let id = source.id;
        let address = net::address(source).to_string();
        let protocol = net::detect(&address);
        let status = STATUS.get(&id);
        let why = lightair_host::media_source::cant_read(id).filter(|w| !w.plays());

        // (colour step: 0 grey, 1 green, 2 amber, 3 red)
        let (step, line) = match (&why, status) {
            (Some(_), _) => (3.0, "Can't play this stream".to_string()),
            (None, Status::Connecting) => (0.0, "Connecting…".to_string()),
            (None, Status::Playing { size, fps }) => (
                1.0,
                format!(
                    "Playing · {}×{}{}",
                    size.0,
                    size.1,
                    if fps >= 1.0 { format!(" · {fps:.0} fps") } else { String::new() }
                ),
            ),
            (None, Status::Lost { .. }) => (2.0, "Lost the stream · trying again".to_string()),
        };
        let now = std::time::Instant::now();
        let eased = ui::motion::remembered(&ElementId::from(SharedString::from(format!("net-dot-{id}"))), step, now);
        let v = eased.value(now);
        let colour = |n: i32| match n {
            0 => tok::text_tertiary(),
            1 => tok::ok(),
            2 => tok::warn(),
            _ => tok::error(),
        };
        let lo = v.floor() as i32;
        let dot = ui::motion::mix_color(colour(lo), colour(lo + 1), v - lo as f32);
        let status_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(line))
            .child(ui::motion::ticking(eased.moving(now)));

        let mut section = self
            .section("Network", None, cx)
            .child(
                self.source_chip(
                    "network-address",
                    "radio",
                    net::shown(&address),
                    format!("Network stream · {}", protocol.map_or("", Protocol::name)),
                    "Change",
                )
                .on_click(cx.listener(move |this, _, window, cx| this.change_network_stream(id, window, cx))),
            )
            .child(status_row)
            .children(why.and_then(|w| self.cant_read_line(Some(w))));

        if protocol == Some(Protocol::Srt) {
            let current = net::latency_ms(&address);
            let options = net::LATENCIES
                .into_iter()
                .map(|(label, ms)| {
                    let mut settings = source.settings.clone();
                    settings["input"] = Value::String(net::with_latency(&address, ms));
                    (label, Command::SetSourceSettings { source: id, settings }, current == ms)
                })
                .collect();
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(56.))
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(12.))
                            .text_color(tok::text_secondary())
                            .child("Latency")
                            .child(ui::info(
                                "net-latency-tip",
                                "How long Lightair waits for lost packets to be sent again. It adds to the delay of the picture.",
                            )),
                    )
                    .child(div().flex_1().min_w_0().child(self.segmented("net-latency-seg", options, cx))),
            );
        }
        section.into_any_element()
    }
}
