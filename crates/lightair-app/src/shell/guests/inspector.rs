//! The guest's Inspector: who they are and their link, their connection (numbers and the route),
//! their picture (camera, resolution), and their own recording's upload. Their sound is on their
//! mixer strip.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests as host;
use lightair_host::guests::api::{Controls, Route, UploadMode};
use lightair_model::{Command, Source};
use serde_json::json;

use super::{Look, State, StudioWindow, avatar, preset_of, preset_words, service, with};
use crate::ui::{self, tok};

/// "2.3 GB", "640 MB".
pub(super) fn size(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{:.0} MB", bytes as f64 / 1e6) }
}

/// "about 12 min", "about 1 h 5 min".
pub(super) fn about(secs: u64) -> String {
    let m = secs.div_ceil(60).max(1);
    if m >= 60 { format!("about {} h {} min", m / 60, m % 60) } else { format!("about {m} min") }
}

/// A guest's own recording, in minutes: how long it is, and how much of it is here.
pub(super) fn minutes(look: &Look) -> Option<(u64, u64)> {
    let ms = look.facts.report.as_ref()?.recording["ms"].as_u64()?;
    let total = ms.div_ceil(60_000).max(1);
    let here = look.uploaded().map_or(0, |f| (total as f32 * f).floor() as u64);
    Some((here, total))
}

/// What their device is: "Mac", "PC", "phone".
pub(super) fn device(look: &Look) -> &'static str {
    match look.facts.report.as_ref() {
        Some(r) if r.mobile => "phone",
        Some(r) if r.os.contains("Mac") || r.os.contains("mac") => "Mac",
        Some(r) if r.os.contains("Windows") => "PC",
        _ => "computer",
    }
}

/// The upload in words: (icon, its state, the numbers under the bar, the bar's colour).
pub(super) fn upload_words(look: &Look, first: &str) -> Option<(&'static str, String, String, Hsla)> {
    let u = look.facts.upload.as_ref()?;
    let to_storage = look.facts.report.as_ref().is_some_and(|r| r.upload["dest"].as_str() == Some("storage"));
    let (here, total) = minutes(look).unwrap_or((0, 0));
    let of = if total > 0 { format!("{here} of {total} min") } else { size(u.here) };
    let rate = if u.kbps > 0 { format!(" · {:.0} Mb/s", (u.kbps as f64 / 1000.0).max(0.1)) } else { String::new() };
    let eta = u.eta_s.map(|e| format!(" · {}", about(e))).unwrap_or_default();
    let left = u.total.saturating_sub(u.here);
    Some(if u.complete {
        ("circle-check", "All here".into(), format!("{total} min · {}", size(u.total)), tok::ok())
    } else if to_storage {
        ("cloud", "Sending to your storage".into(), format!("{of} there · then fetched to this Mac"), tok::text())
    } else if look.route() == Route::Relayed && u.state != "sending" {
        (
            "globe",
            format!("Relayed: sends after the show through your relay · about {}", size(left)),
            format!("{of} here"),
            tok::text_secondary(),
        )
    } else if u.waiting_turn {
        (
            "clock",
            "Next: the others send first".into(),
            format!("{of} here · its turn comes when there's room"),
            tok::text_secondary(),
        )
    } else {
        match u.state.as_str() {
            "sending" => ("upload", "Sending while there's room".into(), format!("{of} here{rate}{eta}"), tok::text()),
            "paused" => (
                "pause",
                "Paused: the call needs the connection".into(),
                format!("{of} here · resumes when there's room"),
                tok::text_secondary(),
            ),
            "after" | "waiting" => (
                "clock",
                format!("Will send after the show{}", u.eta_s.map(|e| format!(" · {}", about(e))).unwrap_or_default()),
                format!("{of} here · {} left", size(left)),
                tok::text_secondary(),
            ),
            _ => ("upload", format!("{first}'s recording"), format!("{of} here"), tok::text_secondary()),
        }
    })
}

impl StudioWindow {
    /// The Guest content of the Inspector.
    pub(in crate::shell) fn guest_section(&self, source: &Source, cx: &mut Context<Self>) -> AnyElement {
        let id = source.id;
        let key = id.to_string();
        let look = Look::of(source);
        let first = source.name.split_whitespace().next().unwrap_or(&source.name).to_string();
        let linked = host::service().invited(&key);
        let s = source.settings.clone();

        // ---- who, and their link
        let who = div()
            .flex()
            .items_center()
            .gap_2p5()
            .pb_3()
            .border_b_1()
            .border_color(tok::border())
            .child(avatar(&source.name, 30.))
            .child(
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
                            .child(source.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(tok::text_tertiary())
                            .child(format!("Guest · {}", preset_words(preset_of(source)).0)),
                    ),
            )
            .child(match linked {
                true => Button::new("guest-copy")
                    .label("Copy link")
                    .icon(ui::icon("copy"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_guest_link(id, cx);
                    }))
                    .into_any_element(),
                false => Button::new("guest-invite")
                    .label("Invite…")
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(move |this, _, window, cx| this.open_guest_sheet(Some(id), window, cx)))
                    .into_any_element(),
            });

        let mut col = div().flex().flex_col().gap_3().pb_3().child(who);
        if look.state == State::CantConnect {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .rounded(px(7.))
                            .border_1()
                            .border_color(tok::error().opacity(0.5))
                            .bg(tok::error().opacity(0.08))
                            .child(ui::icon("circle-x").size(px(14.)).text_color(tok::error()))
                            .child(
                                div().flex_1().min_w_0().text_size(px(12.)).child("Their network blocks direct calls"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("guest-add-relay").label("Add a relay…").xsmall().primary().on_click(
                                    cx.listener(|this, _, window, cx| this.open_connect_cloudflare(window, cx)),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_tertiary())
                                    .child(format!("or ask {first} to try another network")),
                            ),
                    ),
            );
        }

        // ---- the connection
        let on_call = matches!(look.state, State::Live | State::Struggling);
        let good = match look.state {
            State::Live => Some(("Good", tok::ok())),
            State::Struggling => Some(("Struggling", tok::warn())),
            State::Reconnecting => Some(("Reconnecting", tok::warn())),
            _ => None,
        };
        let status = good.map(|(t, c)| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().size(px(6.)).rounded_full().bg(c))
                .child(div().text_size(px(11.5)).text_color(c).child(t))
                .into_any_element()
        });
        let st = look.facts.stats.unwrap_or_default();
        let report = look.facts.report.clone().unwrap_or_default();
        let bad = |b: bool| if b { tok::warn() } else { tok::text() };
        let dash = || "—".to_string();
        let cell = |name: String, value: String, colour: Hsla| {
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(name))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_family(crate::ui::MONO)
                        .text_color(colour)
                        .child(value),
                )
        };
        let their = match (report.mobile, report.battery, report.cpu.clone()) {
            (true, Some((b, _)), _) => {
                (format!("Their {}", device(&look)), format!("Battery {:.0} %", b * 100.0), b < 0.2)
            }
            (_, _, Some(cpu)) => (
                format!("Their {}", device(&look)),
                format!("CPU {cpu}"),
                matches!(cpu.as_str(), "serious" | "critical"),
            ),
            (_, Some((b, _)), None) => {
                (format!("Their {}", device(&look)), format!("Battery {:.0} %", b * 100.0), b < 0.2)
            }
            _ => (format!("Their {}", device(&look)), dash(), false),
        };
        let route = match look.route() {
            Route::Local => "This network",
            Route::Direct => "Direct",
            Route::Router => "Router",
            Route::Relayed => "Relayed",
            Route::Unknown => "—",
        };
        let grid = div()
            .grid()
            .grid_cols(3)
            .gap_x_3()
            .gap_y_2p5()
            .child(cell(
                "Picture".into(),
                if on_call { look.picture().unwrap_or_else(dash) } else { dash() },
                bad(on_call && st.height > 0 && st.height < 720),
            ))
            .child(cell(
                "Bitrate".into(),
                if on_call { format!("{:.1} Mb/s", st.kbps_in as f64 / 1000.0) } else { dash() },
                tok::text(),
            ))
            .child(cell(
                "Loss".into(),
                if on_call { format!("{:.1} %", st.loss * 100.0) } else { dash() },
                bad(st.loss > 0.03),
            ))
            .child(cell(
                "Round trip".into(),
                if on_call && st.rtt_ms > 0 { format!("{} ms", st.rtt_ms) } else { dash() },
                bad(st.rtt_ms > 200),
            ))
            .child(cell("Route".into(), if on_call { route.into() } else { dash() }, tok::text()))
            .child(cell(their.0, their.1, bad(their.2)));
        // the program they see back: said only when it's the small one (their link can't carry
        // the other)
        let small = on_call && service().return_quality(&key) == Some(host::api::ReturnQuality::Small);
        let section = self.section("Connection", status, cx).child(grid);
        col = col.child(if small {
            section.child(
                div().pt_2().text_size(px(11.5)).text_color(tok::text_secondary()).child("Return picture: Small"),
            )
        } else {
            section
        });

        // ---- the picture: their camera, the call's resolution
        let cameras: Vec<(String, String)> = report.devices["cameras"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some((c["id"].as_str()?.to_string(), c["label"].as_str().unwrap_or("Camera").to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let chosen = s["camera_id"].as_str().map(str::to_string);
        let camera_name = chosen
            .as_ref()
            .and_then(|c| cameras.iter().find(|(i, _)| i == c))
            .or(cameras.first())
            .map_or_else(|| "Their camera".to_string(), |(_, l)| l.clone());
        let camera = {
            let (me, cameras, settings) = (cx.entity().downgrade(), cameras.clone(), s.clone());
            let (key, chosen) = (key.clone(), chosen.clone());
            Button::new("guest-camera")
                .label(camera_name)
                .xsmall()
                .outline()
                .w_full()
                .dropdown_caret(true)
                .disabled(cameras.len() < 2)
                .dropdown_menu(move |mut menu, _, _| {
                    for (cid, label) in cameras.clone() {
                        let (me, key, settings) = (me.clone(), key.clone(), settings.clone());
                        let on = chosen.as_deref() == Some(cid.as_str());
                        menu = menu.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                            service().control(&key, &Controls { camera_id: Some(cid.clone()), ..Controls::default() });
                            let settings = with(&settings, "camera_id", json!(cid));
                            let _ = me.update(cx, |this, cx| {
                                this.exec(Command::SetSourceSettings { source: id, settings }, cx)
                            });
                        }));
                    }
                    menu
                })
        };
        let height = s["height"].as_u64().unwrap_or(1080);
        let mut res = div().flex().min_w_0().gap_0p5().p_0p5().rounded(px(6.)).bg(tok::bg_raised());
        for (i, (label, h)) in [("720p", 720u64), ("1080p", 1080), ("4K", 2160)].into_iter().enumerate() {
            let on = height == h;
            let (key, settings) = (key.clone(), s.clone());
            res = res.child(
                div()
                    .id(("guest-res", i))
                    .flex_1()
                    .text_center()
                    .py_1()
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                    .when(!on, |d| d.text_color(tok::text_tertiary()).hover(|d| d.text_color(tok::text_secondary())))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if on {
                            return;
                        }
                        service().control(&key, &Controls { height: Some(h as u32), ..Controls::default() });
                        this.exec(
                            Command::SetSourceSettings { source: id, settings: with(&settings, "height", json!(h)) },
                            cx,
                        );
                    })),
            );
        }
        let line = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex_1().min_w_0().child(control))
        };
        col = col.child(
            self.section(
                "Picture",
                Some(
                    ui::info("guest-picture-info", "The live call only: their own recording is always at its best.")
                        .into_any_element(),
                ),
                cx,
            )
            .child(line("Camera", camera.into_any_element()))
            .child(line("Resolution", res.into_any_element())),
        );

        // ---- their sound: echo cancellation on their side (and who changed it), what they hear
        let echo = look.facts.echo;
        let echo_on = echo.is_none_or(|e| e.on);
        let by = match echo.map(|e| e.by) {
            Some(host::api::EchoBy::Guest) => format!(" · {first} turned it {}", if echo_on { "on" } else { "off" }),
            Some(host::api::EchoBy::Host) => format!(" · you turned it {}", if echo_on { "on" } else { "off" }),
            _ => String::new(),
        };
        let echo_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Echo cancellation"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(format!("{}{by}", if echo_on { "On" } else { "Off" })),
                    ),
            )
            .child(ui::switch_small("guest-insp-echo", echo_on).on_click({
                let key = key.clone();
                cx.listener(move |_, _, _, cx| {
                    service().set_echo(&key, !echo_on);
                    cx.notify();
                })
            }));
        let hears = host::Hears::from_settings(&s);
        let hears_name = |h: host::Hears| match h {
            host::Hears::Everyone => format!("Everyone but {first}"),
            host::Hears::Program => "Program mix".into(),
            host::Hears::Silence => "Silence".into(),
        };
        let hears_button = {
            let (me, settings, first_name) = (cx.entity().downgrade(), s.clone(), first.clone());
            Button::new("guest-hears")
                .label(hears_name(hears))
                .xsmall()
                .outline()
                .w_full()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for h in [host::Hears::Everyone, host::Hears::Program, host::Hears::Silence] {
                        let (me, settings) = (me.clone(), settings.clone());
                        let name = match h {
                            host::Hears::Everyone => format!("Everyone but {first_name}"),
                            host::Hears::Program => "Program mix".into(),
                            host::Hears::Silence => "Silence".into(),
                        };
                        menu = menu.item(PopupMenuItem::new(name).checked(h == hears).on_click(move |_, _, cx| {
                            let settings = with(&settings, "hears", json!(h.label()));
                            let _ = me.update(cx, |this, cx| {
                                this.exec(Command::SetSourceSettings { source: id, settings }, cx)
                            });
                        }));
                    }
                    menu
                })
        };
        col = col.child(
            self.section("Sound", Some(ui::info("guest-sound-info", "Their sound is on their mixer strip: microphone, effects, Talk. Echo cancellation runs on their side, synced with their page. What they hear: everyone but them by default, so there's no echo.").into_any_element()), cx)
                .child(echo_row)
                .child(line("Hears", hears_button.into_any_element())),
        );

        // ---- their own recording: when it uploads, and how far it's got
        let mode = UploadMode::from_label(s["upload"].as_str().unwrap_or("auto"));
        let mode_button = {
            let (me, settings, key) = (cx.entity().downgrade(), s.clone(), key.clone());
            Button::new("guest-upload-mode")
                .label(match mode {
                    UploadMode::Auto => "Auto",
                    UploadMode::During => "During the call",
                    UploadMode::After => "After the call",
                })
                .xsmall()
                .outline()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.min_w(px(230.));
                    for (m, name, what) in [
                        (UploadMode::Auto, "Auto", "Sends when the call leaves room"),
                        (UploadMode::During, "During the call", "Sends alongside the call"),
                        (UploadMode::After, "After the call", "Waits until the show ends"),
                    ] {
                        let (me, settings, key) = (me.clone(), settings.clone(), key.clone());
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .py_0p5()
                                    .child(div().text_size(px(12.5)).child(name))
                                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(what))
                            })
                            .checked(m == mode)
                            .on_click(move |_, _, cx| {
                                service().set_upload_mode(&key, m);
                                let settings = with(&settings, "upload", json!(m.label()));
                                let _ = me.update(cx, |this, cx| {
                                    this.exec(Command::SetSourceSettings { source: id, settings }, cx)
                                });
                            }),
                        );
                    }
                    menu
                })
        };
        let recording_now = report.recording["state"].as_str() == Some("recording");
        let mut upload = self.section("Upload", Some(mode_button.into_any_element()), cx);
        match upload_words(&look, &first) {
            Some((icon, words, numbers, colour)) => {
                let f = look.uploaded().unwrap_or(0.0);
                let relayed = icon == "globe";
                upload = upload
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                ui::icon(icon)
                                    .size(px(14.))
                                    .text_color(if colour == tok::ok() { colour } else { tok::text_secondary() })
                                    .mt(px(1.)),
                            )
                            .child(div().flex_1().min_w_0().text_size(px(12.5)).child(words)),
                    )
                    .child(div().h(px(4.)).w_full().rounded_full().bg(tok::border_strong()).child(
                        div().h_full().w(relative(f)).rounded_full().bg(if colour == tok::ok() {
                            tok::ok()
                        } else {
                            tok::text_secondary()
                        }),
                    ))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_tertiary())
                            .child(numbers),
                    )
                    .when(relayed && !super::storage_set(), |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .text_color(tok::text_secondary())
                                        .child("Connect storage to send it straight there"),
                                )
                                .child(
                                    Button::new("guest-connect-storage").label("Connect…").xsmall().outline().on_click(
                                        cx.listener(|this, _, window, cx| this.open_connect_cloudflare(window, cx)),
                                    ),
                                ),
                        )
                    });
            }
            None if look.not_recording().is_some() => {
                let why = look.not_recording().unwrap_or_default();
                upload = upload.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(ui::icon("triangle-alert").size(px(13.)).text_color(tok::warn()).mt(px(1.)))
                        .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::warn()).child(
                            if why.is_empty() {
                                format!("Not recording on {first}'s side: their browser can't, or has no room")
                            } else {
                                format!("Not recording on {first}'s side: {why}")
                            },
                        )),
                );
            }
            None => {
                let (dot, words) = if recording_now {
                    let ms = report.recording["ms"].as_u64().unwrap_or(0) / 1000;
                    (tok::live(), format!("Recording on {first}'s {} · {}:{:02}", device(&look), ms / 60, ms % 60))
                } else {
                    (tok::text_tertiary(), format!("{first}'s own recording starts when you record"))
                };
                upload = upload.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
                        .child(
                            div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(words),
                        ),
                );
            }
        }
        if look.facts.upload.is_some() {
            upload = upload.child(
                div().flex().child(
                    Button::new("guest-see-all")
                        .label("See all guests' recordings")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.open_guest_recordings(cx))),
                ),
            );
        }
        col = col.child(upload);

        // ---- leave the call
        let gone = matches!(look.state, State::NoLink | State::Ended | State::Waiting);
        col =
            col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("guest-open-invite").label("Invite…").xsmall().ghost().on_click(
                            cx.listener(move |this, _, window, cx| this.open_guest_sheet(Some(id), window, cx)),
                        ),
                    )
                    .child(div().flex_1())
                    .when(!gone, |d| {
                        let key = key.clone();
                        d.child(
                            div()
                                .id("guest-remove")
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .cursor_pointer()
                                .hover(|d| d.bg(tok::bg_selected()))
                                .text_size(px(12.))
                                .text_color(tok::error())
                                .child(format!("Remove {first}"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    service().remove(&key);
                                    cx.notify();
                                })),
                        )
                    }),
            );
        col.into_any_element()
    }
}
