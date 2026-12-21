//! Invite a guest (v2): who (people invited before first, or someone new), their preset, their
//! own link (the same every episode), Hide my address, and whether direct calls work from here.

use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests as host;
use lightair_host::guests::api::Preset;
use lightair_model::{Command, Id};
use serde_json::json;

use super::{Look, State, StudioWindow, avatar, preset_of, preset_words, service, store, with};
use crate::ui::{self, tok};

pub(in crate::shell) struct GuestSheet {
    /// The guest chosen (`None`: choosing who).
    pub source: Option<Id>,
    /// Someone new's name being typed.
    new_name: Option<(Entity<InputState>, Subscription)>,
    /// Chosen in this sheet as someone new (the "New" tag).
    new: bool,
    /// The link is theirs from before.
    same_as_last: bool,
    copied: Option<Instant>,
    error: Option<String>,
}

/// "last on 12 Dec", "Hasn't joined yet".
fn last_on(p: &store::Person) -> String {
    let preset = preset_words(Preset::from_label(&p.preset)).0;
    match p.last_ms.and_then(chrono::DateTime::from_timestamp_millis) {
        Some(t) => format!("{preset} · last on {}", t.with_timezone(&chrono::Local).format("%-d %b")),
        None => "Hasn't joined yet".into(),
    }
}

impl StudioWindow {
    /// Opens the invite sheet: for a guest, or (`None`) to choose who.
    pub(in crate::shell) fn open_guest_sheet(
        &mut self,
        source: Option<Id>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        super::service();
        self.guest_sheet =
            Some(GuestSheet { source, new_name: None, new: false, same_as_last: false, copied: None, error: None });
        ui::motion::forget_reveals(&[
            "guest-sheet-max",
            "guest-sheet-same",
            "guest-sheet-error",
            "guest-sheet-net-ok",
            "guest-sheet-net-bad",
        ]);
        if let Some(s) = source
            && !service().invited(&s.to_string())
        {
            let made = self.make_guest_link(s, cx);
            self.sheet_made(made);
        } else if let Some(s) = source {
            // the link they have: theirs from before, if they've been on a show with it
            let workspace = self.studio.read(cx).workspace().clone();
            let person = workspace.sources.get(&s).map(|x| super::person_of(x)).unwrap_or_default();
            let same = super::has_kept_link(&person) && store::person(&person).is_some_and(|p| p.last_ms.is_some());
            if let Some(sheet) = &mut self.guest_sheet {
                sheet.same_as_last = same;
            }
        }
        self.run_guests(cx);
        cx.notify();
    }

    fn sheet_made(&mut self, made: Result<bool, String>) {
        if let Some(sheet) = &mut self.guest_sheet {
            match made {
                Ok(same) => {
                    sheet.same_as_last = same;
                    sheet.error = None;
                }
                Err(e) => sheet.error = Some(e),
            }
        }
    }

    pub(in crate::shell) fn close_guest_sheet(&mut self, cx: &mut Context<Self>) {
        self.guest_sheet = None;
        cx.notify();
    }

    /// Someone invited before, chosen: their source here (added if this workspace hasn't one),
    /// their own link.
    fn sheet_choose(&mut self, person: store::Person, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let here = workspace
            .sources
            .values()
            .find(|s| s.kind == super::KIND && super::person_of(s) == person.id)
            .map(|s| s.id);
        let source = match here {
            Some(s) => Some(s),
            None => {
                let name = person.name.clone();
                self.add_guest_source(Some(person), &name, cx)
            }
        };
        let Some(source) = source else { return };
        if let Some(sheet) = &mut self.guest_sheet {
            sheet.source = Some(source);
            sheet.new = false;
            sheet.new_name = None;
        }
        let made = if service().invited(&source.to_string()) {
            Ok(super::has_kept_link(&person_of_source(&workspace, source)))
        } else {
            self.make_guest_link(source, cx)
        };
        self.sheet_made(made);
        cx.notify();
    }

    /// New guest…: their name is typed in place of the chooser.
    fn sheet_start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Their name"));
        input.update(cx, |s, cx| s.focus(window, cx));
        let events = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let typed = input.read(cx).value().trim().to_string();
                this.sheet_new_guest(&typed, cx);
            }
        });
        if let Some(sheet) = &mut self.guest_sheet {
            sheet.new_name = Some((input, events));
        }
        cx.notify();
    }

    /// Someone new, by name: their source and their own link.
    pub(super) fn sheet_new_guest(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = host::api::clean_name(name);
        if name.is_empty() || self.guest_sheet.is_none() {
            return;
        }
        let Some(source) = self.add_guest_source(None, &name, cx) else { return };
        if let Some(sheet) = &mut self.guest_sheet {
            sheet.source = Some(source);
            sheet.new = true;
            sheet.new_name = None;
        }
        let made = self.make_guest_link(source, cx);
        self.sheet_made(made.map(|_| false));
        cx.notify();
    }

    pub(super) fn set_guest_preset(&mut self, source: Id, preset: Preset, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(s) = workspace.sources.get(&source) else { return };
        let settings = with(&s.settings, "preset", json!(preset.label()));
        self.exec(Command::SetSourceSettings { source, settings: settings.clone() }, cx);
        service().update(&source.to_string(), host::invite_settings(&s.name, &settings));
        if let Some(mut p) = store::person(&super::person_of(s)) {
            p.preset = preset.label().into();
            store::keep(p);
        }
    }

    fn set_guest_hide(&mut self, source: Id, on: bool, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(s) = workspace.sources.get(&source) else { return };
        let settings = with(&s.settings, "hide_address", json!(on));
        self.exec(Command::SetSourceSettings { source, settings: settings.clone() }, cx);
        service().update(&source.to_string(), host::invite_settings(&s.name, &settings));
    }

    /// The Invite a guest sheet, while open.
    pub(in crate::shell) fn guest_sheet_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.guest_sheet.as_ref()?;
        let workspace = self.studio.read(cx).workspace();
        let source = sheet.source.and_then(|id| workspace.sources.get(&id)).map(|s| (**s).clone());
        let id = source.as_ref().map(|s| s.id);
        let look = source.as_ref().map(Look::of);
        let preset = source.as_ref().map(preset_of).unwrap_or_default();
        let link = id.and_then(|id| host::service().link(&id.to_string()));
        let copied = sheet.copied.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        let relay = super::relay_set();
        let net = super::network();

        let label = |text: &'static str| {
            div().w(px(112.)).flex_none().text_size(px(12.5)).text_color(tok::text_secondary()).child(text)
        };
        let row = |name: &'static str, control: AnyElement, info: Option<(&'static str, &'static str)>| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(30.))
                .child(label(name))
                .child(div().flex_1().min_w_0().child(control))
                .child(match info {
                    Some((i, t)) => ui::info(i, t).into_any_element(),
                    None => div().w(px(12.)).flex_none().into_any_element(),
                })
        };

        // ---- who: the chooser (people before first), or someone new's name
        let chooser: AnyElement = match (&sheet.new_name, &source) {
            (Some((input, _)), _) => Input::new(input).small().into_any_element(),
            (None, chosen) => {
                let people = store::people();
                let me = cx.entity().downgrade();
                let face = match chosen {
                    Some(s) => div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(avatar(&s.name, 20.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(tok::text())
                                .child(s.name.clone()),
                        )
                        .when(sheet.new, |d| {
                            d.child(div().flex_1()).child(
                                div()
                                    .flex_none()
                                    .px_1()
                                    .rounded(px(3.))
                                    .bg(tok::bg_selected())
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tok::text_secondary())
                                    .child("New"),
                            )
                        }),
                    None => div().text_size(px(12.5)).text_color(tok::text_tertiary()).child("Choose a guest…"),
                };
                let chosen_person = chosen.as_ref().map(super::person_of);
                div()
                    .id("guest-sheet-who")
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if chosen.is_none() { tok::border_strong() } else { tok::border() })
                    .bg(tok::bg_raised())
                    .cursor_pointer()
                    .child(div().flex_1().min_w_0().child(face))
                    .child(ui::icon("chevrons-up-down").size(px(13.)).text_color(tok::text_tertiary()))
                    .child(
                        // the menu opens from the whole field
                        div().absolute().inset_0().child(
                            Button::new("guest-sheet-who-menu").ghost().w_full().h_full().dropdown_menu(
                                move |mut menu, _, _| {
                                    menu = menu.min_w(px(280.));
                                    for p in people.clone() {
                                        let me = me.clone();
                                        let on = chosen_person.as_deref() == Some(p.id.as_str());
                                        let (name, sub) = (p.name.clone(), last_on(&p));
                                        menu = menu.item(
                                            PopupMenuItem::element(move |_, _| {
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .py_0p5()
                                                    .child(avatar(&name, 26.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .min_w_0()
                                                            .child(div().text_size(px(12.5)).child(name.clone()))
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.))
                                                                    .text_color(tok::text_tertiary())
                                                                    .child(sub.clone()),
                                                            ),
                                                    )
                                            })
                                            .checked(on)
                                            .on_click(move |_, _, cx| {
                                                let p = p.clone();
                                                let _ = me.update(cx, |this, cx| this.sheet_choose(p, cx));
                                            }),
                                        );
                                    }
                                    if !people.is_empty() {
                                        menu = menu.separator();
                                    }
                                    let me = me.clone();
                                    menu.item(PopupMenuItem::new("New guest…").icon(ui::icon("plus")).on_click(
                                        move |_, window, cx| {
                                            let _ = me.update(cx, |this, cx| this.sheet_start_new(window, cx));
                                        },
                                    ))
                                },
                            ),
                        ),
                    )
                    .relative()
                    .into_any_element()
            }
        };

        // ---- the preset: six, each with what it's for
        let preset_button = {
            let me = cx.entity().downgrade();
            Button::new("guest-sheet-preset")
                .label(preset_words(preset).0)
                .small()
                .outline()
                .w_full()
                .dropdown_caret(true)
                .disabled(id.is_none())
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.min_w(px(300.));
                    for p in Preset::ALL {
                        let (name, what) = preset_words(p);
                        let me = me.clone();
                        menu = menu.item(
                            PopupMenuItem::element(move |_, _| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .py_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child(name),
                                            )
                                            .when(p == Preset::Podcast, |d| {
                                                d.child(
                                                    div()
                                                        .px_1()
                                                        .rounded(px(3.))
                                                        .border_1()
                                                        .border_color(tok::border_strong())
                                                        .text_size(px(10.))
                                                        .text_color(tok::text_secondary())
                                                        .child("Default"),
                                                )
                                            }),
                                    )
                                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(what))
                            })
                            .checked(p == preset)
                            .on_click(move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| {
                                    if let Some(source) = this.guest_sheet.as_ref().and_then(|s| s.source) {
                                        this.set_guest_preset(source, p, cx);
                                    }
                                });
                            }),
                        );
                    }
                    menu
                })
        };
        let max_note = ui::motion::reveal("guest-sheet-max", 12.0, preset == Preset::Max, || {
            div()
                .flex()
                .gap_1p5()
                .pl(px(122.))
                .pr(px(22.))
                .child(ui::icon("wifi").size(px(12.)).text_color(tok::text_tertiary()).mt(px(2.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(tok::text_secondary())
                        .child("Needs a strong connection. Their own recording is always at its best."),
                )
        });

        // ---- the link, and Copy link
        let link_box = div()
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .flex()
            .items_center()
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(tok::border())
            .bg(tok::bg_raised())
            .font_family(crate::ui::MONO)
            .text_size(px(11.))
            .text_color(if link.is_some() { tok::text() } else { tok::text_tertiary() })
            .child(div().min_w_0().truncate().child(match (&link, id) {
                (Some(l), _) => l.trim_start_matches("https://").to_string(),
                (None, Some(_)) => "No link: it was revoked".into(),
                (None, None) => "Their link appears here".into(),
            }));
        let link_button = match (&link, id) {
            (Some(_), Some(id)) => Button::new("guest-sheet-copy")
                .label(if copied { "Copied" } else { "Copy link" })
                .icon(ui::icon(if copied { "check" } else { "copy" }))
                .small()
                .primary()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.copy_guest_link(id, cx)
                        && let Some(s) = this.guest_sheet.as_mut()
                    {
                        s.copied = Some(Instant::now());
                    }
                    cx.notify();
                    // the label goes back by itself
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(2100)).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                }))
                .into_any_element(),
            (None, Some(id)) => Button::new("guest-sheet-new-link")
                .label("New link")
                .small()
                .primary()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let made = this.make_guest_link(id, cx);
                    this.sheet_made(made);
                }))
                .into_any_element(),
            _ => Button::new("guest-sheet-copy-off")
                .label("Copy link")
                .icon(ui::icon("copy"))
                .small()
                .outline()
                .disabled(true)
                .into_any_element(),
        };
        let first_name = source
            .as_ref()
            .map(|s| s.name.split_whitespace().next().unwrap_or(&s.name).to_string())
            .unwrap_or_default();
        let same = ui::motion::reveal("guest-sheet-same", 12.0, sheet.same_as_last && link.is_some(), {
            let first_name = first_name.clone();
            move || {
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(ui::icon("check").size(px(12.)).text_color(tok::text_tertiary()))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(tok::text_secondary())
                            .child(format!("{first_name}'s own link, the same as last time")),
                    )
            }
        });

        // ---- Hide my address (needs a relay)
        let hide_on = source.as_ref().is_some_and(|s| s.settings["hide_address"].as_bool().unwrap_or(false)) && relay;
        let hide = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .when(!relay, |d| {
                d.child(div().text_size(px(11.5)).text_color(tok::text_tertiary()).child("Needs a relay"))
            })
            .child(
                ui::switch("guest-sheet-hide", hide_on)
                    .when(!relay || id.is_none(), |d| d.opacity(0.5).cursor_default())
                    .when(relay && id.is_some(), |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(id) = id {
                                this.set_guest_hide(id, !hide_on, cx);
                            }
                        }))
                    }),
            );

        // ---- whether direct calls work from here
        let strict = !net.direct_calls_work() && net.nat != host::api::Nat::Checking;
        let net_ok = ui::motion::reveal("guest-sheet-net-ok", 12.0, !strict, || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(24.))
                .child(
                    ui::icon(if net.nat == host::api::Nat::Checking { "loader" } else { "wifi" })
                        .size(px(13.))
                        .text_color(match net.nat {
                            host::api::Nat::Checking => tok::text_tertiary(),
                            host::api::Nat::Strict | host::api::Nat::Blocked => tok::warn(),
                            _ => tok::ok(),
                        }),
                )
                .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(net.describe()))
                .child(ui::info(
                    "guest-sheet-net-info",
                    "Checked before the show, and again when your network changes. A guest whose network blocks direct calls needs a relay.",
                ))
        });
        let net_bad = ui::motion::reveal("guest-sheet-net-bad", 12.0, strict, || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(px(7.))
                .border_1()
                .border_color(tok::warn().opacity(0.45))
                .bg(tok::warn().opacity(0.08))
                .child(ui::icon("triangle-alert").size(px(14.)).text_color(tok::warn()))
                .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text()).child(
                    if net.nat == host::api::Nat::Blocked {
                        "Your network blocks direct calls"
                    } else {
                        "Your network makes direct calls unreliable"
                    },
                ))
                .child(
                    Button::new("guest-sheet-add-relay")
                        .label("Add a relay…")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|this, _, window, cx| this.open_connect_cloudflare(window, cx))),
                )
        });

        // ---- where they are
        let (dot, line, asking) = match (&look, &source) {
            (Some(l), Some(s)) => {
                let first = s.name.split_whitespace().next().unwrap_or(&s.name).to_string();
                let line = match l.state {
                    State::NoLink | State::Ended => "No link: make a new one to invite them".to_string(),
                    State::Waiting => format!("Waiting for {first} to open the link"),
                    State::Asking => format!("{} is asking to join", l.who),
                    State::Joining => format!("{} is joining…", l.who),
                    State::CantConnect => format!("{}'s network blocks direct calls", l.who),
                    State::Reconnecting => format!("{} is reconnecting…", l.who),
                    State::Left => format!("{} left", l.who),
                    State::Live | State::Struggling => {
                        let mut parts = vec![format!("{} is here", l.who)];
                        parts.extend(l.picture());
                        parts.extend(l.facts.stats.map(|s| s.rtt_ms).filter(|m| *m > 0).map(|m| format!("{m} ms")));
                        parts.join(" · ")
                    }
                };
                (l.colour(), line, l.state == State::Asking)
            }
            _ => (tok::text_tertiary(), "Choose who to invite".to_string(), false),
        };
        let pill = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(32.))
            .px(px(10.))
            .py_1()
            .rounded(px(6.))
            .bg(tok::bg_app())
            .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_secondary()).child(line))
            .when(asking, |d| {
                let key = id.map(|i| i.to_string()).unwrap_or_default();
                let k2 = key.clone();
                d.child(Button::new("guest-sheet-decline").label("Decline").xsmall().ghost().on_click(cx.listener(
                    move |_, _, _, cx| {
                        service().decline(&key);
                        cx.notify();
                    },
                )))
                .child(Button::new("guest-sheet-admit").label("Admit").xsmall().primary().on_click(
                    cx.listener(move |_, _, _, cx| {
                        service().admit(&k2);
                        cx.notify();
                    }),
                ))
            });
        let error = ui::motion::reveal("guest-sheet-error", 12.0, sheet.error.is_some(), || {
            div().text_size(px(12.)).text_color(tok::error()).child(sheet.error.clone().unwrap_or_default())
        });

        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .map(|d| match (id, &link) {
                (Some(id), Some(_)) => d.child(
                    Button::new("guest-sheet-revoke")
                        .label("Revoke link")
                        .small()
                        .ghost()
                        .tooltip("The link stops working; next time they get a new one")
                        .on_click(cx.listener(move |this, _, _, cx| this.revoke_guest_link(id, cx))),
                ),
                (None, _) => d.child(
                    Button::new("guest-sheet-cancel")
                        .label("Cancel")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.close_guest_sheet(cx))),
                ),
                _ => d,
            })
            .child(div().flex_1())
            .child(
                Button::new("guest-sheet-done")
                    .label("Done")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.close_guest_sheet(cx))),
            );
        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p_4()
            .child(row("Guest", chooser, None))
            .child(row(
                "Preset",
                preset_button.into_any_element(),
                Some((
                    "guest-sheet-preset-info",
                    "A starting point for what they send live and what their own browser records. Change it on their strip and in the Inspector afterwards.",
                )),
            ))
            .child(max_note)
            .child(div().flex().gap_2().child(link_box).child(link_button))
            .child(same)
            .child(row(
                "Hide my address",
                hide.into_any_element(),
                Some((
                    "guest-sheet-hide-info",
                    "The call goes through your relay, so the guest never sees this Mac's address.",
                )),
            ))
            .child(net_ok)
            .child(net_bad)
            .child(pill)
            .child(error);
        let header = div()
            .h(px(48.))
            .flex()
            .items_center()
            .gap_1p5()
            .px_4()
            .border_b_1()
            .border_color(tok::border())
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Invite a guest"))
            .child(div().flex_1())
            .child(
                ui::icon_button("guest-sheet-close", "x", tok::text_secondary())
                    .on_click(cx.listener(|this, _, _, cx| this.close_guest_sheet(cx))),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(96.))
                .bg(tok::scrim())
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_guest_sheet(cx)))
                .child(
                    div()
                        .id("guest-sheet")
                        .w(px(440.))
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(header)
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

fn person_of_source(workspace: &lightair_model::Workspace, source: Id) -> String {
    workspace.sources.get(&source).map(|x| super::person_of(x)).unwrap_or_default()
}
