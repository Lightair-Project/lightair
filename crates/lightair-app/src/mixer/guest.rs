//! A remote guest's strip: their sound like any mic's, with what only a guest has. At its foot
//! their microphone (one of theirs, as their page lists them); above the routing Echo
//! cancellation (the one switch on their side, synced with their page, with who changed it last)
//! and Hears (what they hear back: everyone but themselves by default); Talk beside Cue and M
//! (hold to talk to them alone); and "Too loud" over the meter when their page says their sound
//! clips before it reaches this Mac. No Solo (Cue is the Studio's).

use std::cell::Cell;

use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;
use lightair_host::guests::api::{Controls, EchoBy};
use lightair_host::guests::{Hears, service};
use lightair_model::{Command, Source};
use serde_json::json;

use super::MixerPanel;
use crate::shell::guests::Facts;
use crate::ui::{self, tok};

thread_local! {
    /// The guest being talked to (Talk held), by source.
    static TALKING: Cell<Option<lightair_model::Id>> = const { Cell::new(None) };
}

fn first(source: &Source) -> String {
    source.name.split_whitespace().next().unwrap_or(&source.name).to_string()
}

fn label(text: &'static str) -> Div {
    div().text_size(px(9.5)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(text)
}

impl MixerPanel {
    /// Echo cancellation and Hears, above the strip's routing.
    pub(super) fn guest_rows(&self, i: usize, source: &Source, cx: &mut Context<Self>) -> Div {
        let key = source.id.to_string();
        let facts = Facts::of(&key);
        let echo = facts.echo;
        let on = echo.is_none_or(|e| e.on);
        let by = echo.and_then(|e| match (e.by, e.on) {
            (EchoBy::Guest, false) => Some(format!("{} turned it off", first(source))),
            (EchoBy::Guest, true) => Some(format!("{} turned it on", first(source))),
            _ => None,
        });
        let echo_row = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().min_w_0().truncate().text_size(px(11.)).child("Echo cancellation"))
                            .child(ui::info(
                                ("guest-echo-info", i),
                                "Runs on their side: only their device can cancel their own speakers' echo. Off for headphones or music. Their page shows who changed it.",
                            )),
                    )
                    .children(by.map(|b| div().min_w_0().truncate().text_size(px(10.)).text_color(tok::text_tertiary()).child(b))),
            )
            .child(ui::switch_small(("guest-echo", i), on).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                service().set_echo(&key, !on);
                this.notify_guest(cx);
            })));
        let hears = Hears::from_settings(&source.settings);
        let who = first(source);
        let hears_name = match hears {
            Hears::Everyone => format!("Everyone but {who}"),
            Hears::Program => "Program mix".into(),
            Hears::Silence => "Silence".into(),
        };
        let (id, settings, me) = (source.id, source.settings.clone(), cx.entity().downgrade());
        let hears_button = gpui_kit::component::button::Button::new(("guest-hears", i))
            .label(hears_name)
            .xsmall()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (h, name) in [
                    (Hears::Everyone, format!("Everyone but {who}")),
                    (Hears::Program, "Program mix".into()),
                    (Hears::Silence, "Silence".into()),
                ] {
                    let (me, s) = (me.clone(), settings.clone());
                    menu = menu.item(PopupMenuItem::new(name).checked(h == hears).on_click(move |_, _, cx| {
                        let mut s = s.clone();
                        if !s.is_object() {
                            s = json!({});
                        }
                        s["hears"] = json!(h.label());
                        let settings = s.clone();
                        let _ = me
                            .update(cx, |this, cx| this.exec(Command::SetSourceSettings { source: id, settings }, cx));
                    }));
                }
                menu
            });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .px_2()
            .py_1p5()
            .border_b_1()
            .border_color(tok::border())
            .child(echo_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(label("HEARS"))
                    .child(div().flex_1().min_w_0().child(hears_button))
                    .child(ui::info(
                        ("guest-hears-info", i),
                        "What they hear back. Everyone but them: the show without their own voice, so there's no echo. Change it only to send the program mix or silence.",
                    )),
            )
            .children(self.guest_too_loud(source))
    }

    /// The strip's foot for a guest: their microphone (one of theirs, as their page lists them).
    pub(super) fn guest_foot(&self, i: usize, source: &Source, cx: &mut Context<Self>) -> AnyElement {
        let key = source.id.to_string();
        let facts = Facts::of(&key);
        let mics: Vec<(String, String)> = facts
            .report
            .as_ref()
            .and_then(|r| r.devices["mics"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|m| {
                Some((m["id"].as_str()?.to_string(), m["label"].as_str().unwrap_or("Microphone").to_string()))
            })
            .collect();
        let chosen = source.settings["mic_id"].as_str().map(str::to_string);
        let name = chosen
            .as_ref()
            .and_then(|c| mics.iter().find(|(i, _)| i == c))
            .or(mics.first())
            .map_or_else(|| format!("{}'s microphone", first(source)), |(_, l)| l.clone());
        let (id, settings, me) = (source.id, source.settings.clone(), cx.entity().downgrade());
        gpui_kit::component::button::Button::new(("guest-mic", i))
            .icon(ui::icon("mic"))
            .label(name)
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .disabled(mics.len() < 2)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::label("Their microphones"));
                for (mid, label) in mics.clone() {
                    let (me, key, s) = (me.clone(), key.clone(), settings.clone());
                    let on = chosen.as_deref() == Some(mid.as_str());
                    menu = menu.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                        service().control(&key, &Controls { mic_id: Some(mid.clone()), ..Controls::default() });
                        let mut s = s.clone();
                        if !s.is_object() {
                            s = json!({});
                        }
                        s["mic_id"] = json!(mid);
                        let settings = s.clone();
                        let _ = me
                            .update(cx, |this, cx| this.exec(Command::SetSourceSettings { source: id, settings }, cx));
                    }));
                }
                menu
            })
            .into_any_element()
    }

    /// Talk: held, the host talks to this guest alone (their page says so).
    pub(super) fn guest_talk(&self, i: usize, source: &Source, w: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = source.id;
        let talking = TALKING.with(Cell::get) == Some(id);
        let now = std::time::Instant::now();
        let eased = ui::motion::remembered(&("guest-talk", i).into(), if talking { 1.0 } else { 0.0 }, now);
        let (k, moving) = (eased.value(now), eased.moving(now));
        let lit = tok::info();
        let fg = ui::motion::mix_color(tok::text_secondary(), tok::text_inverse(), k);
        let stop = move |this: &mut MixerPanel, cx: &mut Context<MixerPanel>| {
            if TALKING.with(Cell::get) == Some(id) {
                TALKING.with(|t| t.set(None));
                service().talkback(&id.to_string(), false);
                this.notify_guest(cx);
            }
        };
        div()
            .id(("guest-talk", i))
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .w(px(w))
            .h(px(26.))
            .rounded(px(5.))
            .border_1()
            .border_color(ui::motion::mix_color(tok::border_strong(), lit, k))
            .bg(ui::motion::mix_color(tok::bg_app(), lit, k))
            .cursor_pointer()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(ui::icon("message-circle").size(px(13.)).text_color(fg))
            .child(div().absolute().child(ui::motion::ticking(moving)))
            .tooltip(ui::tip(format!("Hold to talk to {} alone", first(source))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    TALKING.with(|t| t.set(Some(id)));
                    service().talkback(&id.to_string(), true);
                    this.notify_guest(cx);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| stop(this, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, _, cx| stop(this, cx)))
    }

    /// "Too loud" under Hears while their page says their sound clips (one line; the whole of it
    /// on hover).
    pub(super) fn guest_too_loud(&self, source: &Source) -> Option<Stateful<Div>> {
        let loud = Facts::of(&source.id.to_string()).report.is_some_and(|r| r.too_loud);
        let words = format!("Too loud: ask {} to turn the mic down", first(source));
        loud.then(|| {
            div()
                .id(("guest-too-loud", source.id.to_string().len()))
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .h(px(22.))
                .rounded(px(5.))
                .border_1()
                .border_color(tok::warn().opacity(0.5))
                .bg(tok::warn().opacity(0.08))
                .child(ui::icon("triangle-alert").size(px(11.)).text_color(tok::warn()).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(10.5))
                        .text_color(tok::warn())
                        .child(words.clone()),
                )
                .tooltip(ui::tip(words))
        })
    }

    fn notify_guest(&self, cx: &mut Context<Self>) {
        cx.notify();
    }
}
