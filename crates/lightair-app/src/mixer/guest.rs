//! A remote guest's strip: shaped like every other strip. A small person mark by the name; Echo
//! cancellation as a row among the effects (green when on; the one switch on their side, synced
//! with their page; who changed it last is in their Inspector); their microphone in the bottom
//! picker like any strip's input (theirs, by name, as their page lists them; the page switches);
//! Talk with Cue and M (hold to talk to them alone); "Too loud" on the meter's readout while their
//! sound clips before it reaches this Mac. What they hear is in their Inspector. No Solo.

use std::cell::Cell;

use gpui_kit::component::Sizable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::*;
use lightair_host::guests::api::Controls;
use lightair_host::guests::service;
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

impl MixerPanel {
    /// Echo cancellation, as a row among the strip's effects: its dot switches it (green on).
    pub(super) fn guest_echo_row(&self, i: usize, source: &Source, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = source.id.to_string();
        let on = Facts::of(&key).echo.is_none_or(|e| e.on);
        div()
            .id(("guest-echo", i))
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.))
            .px_1()
            .gap_1()
            .border_b_1()
            .border_color(tok::border())
            .child(
                div()
                    .id(("guest-echo-dot", i))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(18.))
                    .cursor_pointer()
                    .child(div().size(px(8.)).rounded_full().bg(if on { tok::ok() } else { tok::text_tertiary() }))
                    .tooltip(ui::tip(if on { "Turn off on their side" } else { "Turn on on their side" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        service().set_echo(&key, !on);
                        this.notify_guest(cx);
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_center()
                    .text_size(px(11.5))
                    .text_color(if on { tok::text() } else { tok::text_tertiary() })
                    .truncate()
                    .child("Echo cancellation"),
            )
            .child(div().flex_none().px_1().child(ui::info(
                ("guest-echo-info", i),
                "Runs on their side: only their device can cancel their own speakers' echo. Synced with their page; who changed it last is in their Inspector.",
            )))
    }

    /// The strip's foot for a guest: their microphone, picked like any strip's input (theirs, by
    /// name, as their page lists them); one microphone shows its name, nothing to pick.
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
        if mics.len() < 2 {
            // nothing to pick: their only microphone (or none listed yet)
            return div()
                .id(("guest-mic", i))
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(tok::border_strong())
                .text_size(px(12.))
                .text_color(tok::text_secondary())
                .child(ui::icon("mic").size(px(13.)).flex_none())
                .child(div().flex_1().min_w_0().truncate().child(name))
                .tooltip(ui::tip(if mics.is_empty() { "Their microphone" } else { "Their only microphone" }))
                .into_any_element();
        }
        let who = first(source);
        let (id, settings, me) = (source.id, source.settings.clone(), cx.entity().downgrade());
        gpui_kit::component::button::Button::new(("guest-mic", i))
            .icon(ui::icon("mic"))
            .label(name)
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::label(format!("{who}'s microphones")));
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
                lightair_host::guests::set_talk(id, None);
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
            .tooltip(ui::tip(format!("Talk to {} (hold)", first(source))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    TALKING.with(|t| t.set(Some(id)));
                    service().talkback(&id.to_string(), true);
                    this.talk_mic(id, cx);
                    this.notify_guest(cx);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| stop(this, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |this, _, _, cx| stop(this, cx)))
    }

    /// Whether their page says their sound clips (the readout says "Too loud").
    pub(super) fn guest_too_loud(&self, source: &Source) -> bool {
        Facts::of(&source.id.to_string()).report.is_some_and(|r| r.too_loud)
    }

    /// The host's microphone (the first mic track's, before its fader and mute) into this
    /// guest's return alone while Talk is held.
    fn talk_mic(&self, guest: lightair_model::Id, cx: &mut Context<Self>) {
        let super::MixerDoc::Live(studio) = &self.doc else { return };
        let workspace = studio.read(cx).workspace().clone();
        let mic = workspace
            .tracks
            .iter()
            .find(|t| workspace.sources.get(&t.source).is_some_and(|s| s.kind == lightair_host::devices::DEVICE_KIND));
        let Some(track) = mic.map(|t| t.id) else { return };
        let never = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mic = studio
            .read(cx)
            .engine()
            .call(move |e| e.reconciler.listen_track(track, lightair_audio::Tap::PreFader, never));
        lightair_host::guests::set_talk(guest, mic);
    }

    fn notify_guest(&self, cx: &mut Context<Self>) {
        cx.notify();
    }
}
