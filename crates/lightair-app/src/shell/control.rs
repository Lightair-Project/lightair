//! Control surfaces (docs/plans/control-surfaces.md): OSC, TSL tally and the Bitfocus Companion
//! row on Settings › Remote control. OSC and tally run beside the remote API: they answer with
//! the same methods (`lightair-remote`'s `osc` and `tsl`).

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_remote::tsl::{self, Display, Status};

use super::StudioWindow;
use super::settings::{group_tip, row_status, switch};
use crate::prefs::ControlSurfaces;
use crate::ui::{self, tok};

/// Pushes events to OSC senders as well as the remote API's clients.
pub(super) struct Out<'a> {
    pub server: Option<&'a lightair_remote::Server>,
    pub osc: Option<&'a lightair_remote::Osc>,
}

impl Out<'_> {
    pub fn emit(&self, name: &str, data: serde_json::Value) {
        if let Some(o) = self.osc {
            o.emit(name, &data);
        }
        if let Some(s) = self.server {
            s.emit(name, data);
        }
    }
}

impl StudioWindow {
    /// Starts, restarts or stops OSC and tally to match the preferences.
    pub(super) fn sync_control(&mut self, cx: &mut Context<Self>) {
        let c = self.prefs.control.clone();
        if !c.osc {
            self.remote.osc = None;
            self.remote.osc_error = None;
        } else {
            let allow = lightair_remote::osc::parse_allow(&c.osc_allow);
            // a chosen network is looked up by name each time: its address can change
            let bind = match &c.osc_interface {
                None => Ok(lightair_remote::osc::bind_address("")),
                Some(name) => {
                    lightair_platform::net::address_of(&lightair_platform::net::interfaces(), name, Some(false))
                        .ok_or_else(|| format!("{} isn't connected", lightair_platform::net::interface_label(name)))
                }
            };
            match bind {
                Err(e) => {
                    self.remote.osc = None;
                    self.remote.osc_error = Some(e);
                }
                Ok(bind) => {
                    if self.remote.osc.as_ref().is_none_or(|o| o.port() != c.osc_port || o.bound() != bind) {
                        // the old one lets go of the port first
                        self.remote.osc = None;
                        match lightair_remote::Osc::start(c.osc_port, bind, allow.clone(), self.api_handler(cx)) {
                            Ok(o) => {
                                self.remote.osc = Some(o);
                                self.remote.osc_error = None;
                            }
                            Err(e) => {
                                tracing::warn!(%e, port = c.osc_port, "OSC couldn't start");
                                self.remote.osc_error = Some(if e.kind() == std::io::ErrorKind::AddrInUse {
                                    format!("Port {} is in use by another app", c.osc_port)
                                } else {
                                    e.to_string()
                                });
                            }
                        }
                    } else if let Some(o) = &self.remote.osc {
                        o.set_allow(allow);
                    }
                }
            }
            self.remote.osc_blocked = self.remote.osc.as_ref().map_or(0, |o| o.dropped());
        }
        if !c.tsl || c.tsl_host.trim().is_empty() {
            self.remote.tsl = None;
        } else {
            let config = tsl::Config {
                host: c.tsl_host.trim().to_string(),
                port: c.tsl_port,
                tcp: c.tsl_tcp,
                screen: c.tsl_screen,
            };
            if self.remote.tsl.as_ref().is_none_or(|t| *t.config() != config) {
                self.remote.tsl = Some(lightair_remote::Tsl::start(config));
                self.remote.tsl_note.clear();
            }
        }
        self.tell_tally(cx);
        cx.notify();
    }

    pub(super) fn set_control(&mut self, f: impl FnOnce(&mut ControlSurfaces), cx: &mut Context<Self>) {
        self.set_pref(|p| f(&mut p.control), cx);
        self.sync_control(cx);
    }

    /// The host field, made when Settings › Remote control opens.
    pub(super) fn prepare_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote.tsl_host.is_some() {
            return;
        }
        let allow = cx.new(|cx| InputState::new(window, cx).placeholder("any sender"));
        let text = self.prefs.control.osc_allow.clone();
        allow.update(cx, |i, cx| i.set_value(text, window, cx));
        cx.subscribe(&allow, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let text = input.read(cx).value().trim().to_string();
                if text != this.prefs.control.osc_allow {
                    this.set_control(|c| c.osc_allow = text, cx);
                }
            }
        })
        .detach();
        self.remote.osc_allow = Some(allow);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("192.168.1.50"));
        let host = self.prefs.control.tsl_host.clone();
        input.update(cx, |i, cx| i.set_value(host, window, cx));
        cx.subscribe(&input, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let host = input.read(cx).value().trim().to_string();
                if host != this.prefs.control.tsl_host {
                    this.set_control(|c| c.tsl_host = host, cx);
                }
            }
        })
        .detach();
        self.remote.tsl_host = Some(input);
    }

    /// Draws the Allowed senders line again when its blocked count has changed.
    pub(super) fn note_osc_blocked(&mut self, cx: &mut Context<Self>) {
        let n = self.remote.osc.as_ref().map_or(0, |o| o.dropped());
        if n != self.remote.osc_blocked {
            self.remote.osc_blocked = n;
            cx.notify();
        }
    }

    /// Program and preview tally for each scene and source, sent when it changes.
    pub(super) fn tell_tally(&mut self, cx: &mut Context<Self>) {
        let Some(tsl) = &self.remote.tsl else {
            self.remote.tsl_note.clear();
            return;
        };
        let from = self.prefs.control.tsl_from;
        let studio = self.studio.read(cx);
        let ws = studio.workspace();
        let program = ws.program;
        let cued = studio.selected_scene.filter(|_| self.cue_scenes);
        let sources_of = |id: Option<Id>| -> Vec<Id> {
            id.and_then(|id| ws.scene(id))
                .map(|s| s.flatten().objects.iter().filter_map(|o| o.source).collect())
                .unwrap_or_default()
        };
        let (on_program, on_cue) = (sources_of(program), sources_of(cued));
        let mut displays = vec![];
        let mut index = u32::from(from);
        let mut next = |name: &str, program: bool, preview: bool| {
            if index <= u32::from(u16::MAX - 1) {
                displays.push(Display {
                    index: index as u16,
                    name: name.to_string(),
                    program,
                    preview: preview && !program,
                });
            }
            index += 1;
        };
        for s in ws.scenes.iter() {
            next(&s.name, program == Some(s.id), cued == Some(s.id));
        }
        let mut sources: Vec<_> = ws.sources.values().collect();
        sources.sort_by_key(|s| s.name.to_lowercase());
        for s in sources {
            next(&s.name, on_program.contains(&s.id), on_cue.contains(&s.id));
        }
        tsl.set(displays);
        // the status line is drawn again only when its words change
        let note = tally_note(&self.prefs.control, tsl.status());
        if note != self.remote.tsl_note {
            self.remote.tsl_note = note;
            cx.notify();
        }
    }

    /// OSC, tally and Companion: the three groups after Remote control's own.
    pub(super) fn control_groups(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(self.osc_group(cx))
            .child(self.tally_group(cx))
            .child(self.companion_group(cx))
    }

    fn osc_group(&self, cx: &mut Context<Self>) -> Div {
        let c = self.prefs.control.clone();
        let on = c.osc;
        let port = c.osc_port;
        let sub = if on { format!("UDP port {port}") } else { "Off".to_string() };
        let tip = "Lightair listens for OSC messages on this UDP port, from TouchOSC, lighting desks and show-control software. Messages are /lightair/…, and every address that sets a state also replies with it to whoever sent it, so a fader follows the mixer. The address list is the ⓘ on Addresses.";
        let list =
            lightair_remote::osc::ADDRESSES.iter().map(|(a, d)| format!("{a} — {d}")).collect::<Vec<_>>().join("\n");
        let copy_list = lightair_remote::osc::address_list();
        let error = self.remote.osc_error.clone();
        let (error_line, error) = match error {
            Some(e) if e.ends_with("isn't connected") => (Some(e), None),
            other => (None, other),
        };
        let allow_field = self.remote.osc_allow.clone();
        let blocked = self.remote.osc.as_ref().map_or(0, |o| o.dropped());
        group_tip("OSC", "Lightair answers OSC for lighting desks, TouchOSC and show-control software.")
            .child(row_status(
                "Listen for OSC",
                &sub,
                tip,
                switch("osc-on", on).on_click(cx.listener(move |this, _, _, cx| this.set_control(|c| c.osc = !on, cx))),
            ))
            .child(ui::motion::reveal("osc-detail", 6., on, move || {
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(row_status(
                        "Port",
                        "",
                        "Most OSC apps send to 8000 by default. Change it here and in the app; Lightair listens again at once.",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(error.map(|e| div().text_size(px(11.)).text_color(tok::error()).child(e)))
                            .child(stepper("osc-port", port.to_string(), cx, move |this, d, cx| {
                                this.set_control(|c| c.osc_port = c.osc_port.saturating_add_signed(d).max(1024), cx)
                            })),
                    ))
                    .child(listen_row(&c, error_line, allow_field, blocked, cx))
                    .child(row_status(
                        "Addresses",
                        &format!("{} addresses", lightair_remote::osc::ADDRESSES.len()),
                        &list,
                        Button::new("osc-copy").label("Copy list").xsmall().outline().on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_list.clone()))
                        }),
                    ))
            }))
    }

    fn tally_group(&self, cx: &mut Context<Self>) -> Div {
        let c = self.prefs.control.clone();
        let on = c.tsl;
        let sub = if on {
            let host = if c.tsl_host.trim().is_empty() {
                "no address yet".to_string()
            } else {
                format!("{}:{}", c.tsl_host.trim(), c.tsl_port)
            };
            format!("TSL 5 · {} {host}", if c.tsl_tcp { "TCP" } else { "UDP" })
        } else {
            "Off".to_string()
        };
        let note = self.remote.tsl_note.clone();
        let host = self.remote.tsl_host.clone();
        group_tip("Tally", "Tell displays, tally lights and NDI cameras what is on air.")
            .child(row_status(
                "Send tally to displays",
                &sub,
                "Tells multiviewer displays and tally lights which scenes and sources are on air (red) and cued (green), over TSL UMD 5.",
                switch("tsl-on", on).on_click(cx.listener(move |this, _, _, cx| this.set_control(|c| c.tsl = !on, cx))),
            ))
            .child(ui::motion::reveal("tsl-detail", 6., on, move || {
                let tcp = c.tsl_tcp;
                let chip = |id: &'static str, label: &'static str, is_tcp: bool, cx: &mut Context<StudioWindow>| {
                    chip_box(id, label.to_string(), tcp == is_tcp)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_control(|c| c.tsl_tcp = is_tcp, cx)))
                };
                let (screen, from, tport) = (c.tsl_screen, c.tsl_from, c.tsl_port);
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(row_status(
                        "Send over",
                        "",
                        "UDP suits most displays. Use TCP if the display connects to Lightair, or the network drops packets.",
                        div().flex().gap_0p5().child(chip("tsl-udp", "UDP", false, cx)).child(chip("tsl-tcp", "TCP", true, cx)),
                    ))
                    .child(row_status(
                        "Address",
                        "",
                        "The display controller's address and port. 8900 is the usual TSL 5 port.",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(host.map(|h| div().w(px(150.)).child(Input::new(&h).small())))
                            .child(stepper("tsl-port", tport.to_string(), cx, move |this, d, cx| {
                                this.set_control(|c| c.tsl_port = c.tsl_port.saturating_add_signed(d).max(1), cx)
                            })),
                    ))
                    .child(row_status(
                        "Screen",
                        &format!("Screen {screen} · displays from {from}"),
                        "Screen is the TSL screen index (0 for most displays). “Displays from” is the display index of the first scene or source. Lightair numbers scenes and sources from there, in the order of the scene list, and labels each display with its name. On the display: red = on air, green = cued, text = the name (16 characters).",
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(stepper("tsl-screen", screen.to_string(), cx, move |this, d, cx| {
                                this.set_control(|c| c.tsl_screen = c.tsl_screen.saturating_add_signed(d), cx)
                            }))
                            .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("from"))
                            .child(stepper("tsl-from", from.to_string(), cx, move |this, d, cx| {
                                this.set_control(|c| c.tsl_from = c.tsl_from.saturating_add_signed(d), cx)
                            })),
                    ))
                    .children((!note.is_empty()).then(|| {
                        let colour = if note.starts_with("Sending") { tok::ok() } else { tok::warn() };
                        div().px(px(11.)).text_size(px(11.)).text_color(colour).child(note.clone())
                    }))
            }))
    }

    fn companion_group(&self, cx: &mut Context<Self>) -> Div {
        let r = self.prefs.remote;
        let server = self.remote.running();
        let tip = "In Bitfocus Companion, add a connection of type “OBS Studio” (obs-websocket 5), then type this address and the password from above. Buttons for scenes, sources, streaming, recording and studio mode work as they do for OBS. For the rest of Lightair, use the Lightair JSON-RPC address under Connect.";
        let g = group_tip(
            "Bitfocus Companion",
            "Companion drives Lightair from Stream Decks, X-keys, Loupedeck and most control panels.",
        );
        let Some(server) = server else {
            return g.child(row_status(
                "Connect Companion",
                "Needs “Let other apps control Lightair” above.",
                tip,
                Button::new("companion-turn-on")
                    .label("Turn on Remote API")
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.set_remote_enabled(cx))),
            ));
        };
        let host =
            if r.lan { crate::slow::LOCAL_IP.get().unwrap_or_else(|| "this-mac".into()) } else { "127.0.0.1".into() };
        let address = format!("ws://{host}:{}", server.addr().port());
        let n = server.clients().iter().filter(|c| c.protocol == "obs-websocket").count();
        let sub = if n == 0 {
            "Waiting for Companion".to_string()
        } else {
            format!("Companion connected · {n} client{}", if n == 1 { "" } else { "s" })
        };
        let a = address.clone();
        g.child(row_status(
            "Connect Companion",
            &sub,
            tip,
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_family(crate::ui::MONO)
                        .text_color(tok::text_secondary())
                        .child(address),
                )
                .child(
                    Button::new("companion-copy")
                        .label("Copy")
                        .xsmall()
                        .outline()
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(a.clone()))),
                ),
        ))
    }

    fn set_remote_enabled(&mut self, cx: &mut Context<Self>) {
        self.set_pref(|p| p.remote.enabled = true, cx);
        self.sync_remote(cx);
    }
}

fn tally_note(c: &ControlSurfaces, s: Status) -> String {
    match s {
        Status::Waiting => String::new(),
        Status::Sending(n) => format!("Sending to {n} display{}", if n == 1 { "" } else { "s" }),
        Status::Unreachable => format!("Can't reach {} · checking again", c.tsl_host.trim()),
    }
}

/// `-  value  +`.
fn stepper(
    id: &'static str,
    value: String,
    cx: &mut Context<StudioWindow>,
    f: impl Fn(&mut StudioWindow, i16, &mut Context<StudioWindow>) + Copy + 'static,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new(ElementId::from((id, 0usize)))
                .icon(ui::icon("minus"))
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| f(this, -1, cx))),
        )
        .child(div().w(px(48.)).text_center().text_size(px(12.)).font_family(crate::ui::MONO).child(value))
        .child(
            Button::new(ElementId::from((id, 1usize)))
                .icon(ui::icon("plus"))
                .xsmall()
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| f(this, 1, cx))),
        )
}

/// A choice in a row of chips, easing as it's chosen (as Settings' own do).
fn chip_box(id: &'static str, label: String, on: bool) -> Stateful<Div> {
    let eid = ElementId::from(id);
    let now = std::time::Instant::now();
    let e = ui::motion::remembered(&eid, if on { 1.0 } else { 0.0 }, now);
    let (lit, moving) = (e.value(now), e.moving(now));
    div()
        .id(eid)
        .px_2()
        .h(px(24.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(11.))
        .cursor_pointer()
        .bg(tok::bg_selected().opacity(lit))
        .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
        .when(!on, |d| d.hover(|d| d.bg(tok::bg_raised())))
        .child(label)
        .child(ui::motion::ticking(moving))
}

/// OSC's "Listen on" and "Allowed senders" rows: who can reach it at all, and who may send.
fn listen_row(
    c: &ControlSurfaces,
    error: Option<String>,
    allow_field: Option<Entity<InputState>>,
    blocked: u64,
    cx: &mut Context<StudioWindow>,
) -> Div {
    let connected: Vec<_> = lightair_platform::net::interfaces().into_iter().filter(|i| i.address.is_ipv4()).collect();
    let mut names: Vec<String> = Vec::new();
    for i in &connected {
        if !names.contains(&i.name) {
            names.push(i.name.clone());
        }
    }
    let chosen = c.osc_interface.clone();
    let label = match &chosen {
        None => "This Mac only".to_string(),
        Some(n) if names.contains(n) => lightair_platform::net::interface_label(n),
        Some(n) => format!("{} (not connected)", lightair_platform::net::interface_label(n)),
    };
    let sub = match &chosen {
        None => "127.0.0.1 · only apps on this Mac".to_string(),
        Some(n) => match lightair_platform::net::address_of(&connected, n, Some(false)) {
            Some(a) => format!("{a} · this network"),
            None => String::new(),
        },
    };
    let me = cx.entity().downgrade();
    let menu = Button::new("osc-listen").label(label).xsmall().outline().dropdown_caret(true).dropdown_menu({
        let chosen = chosen.clone();
        move |mut menu, _, _| {
            let mut all = names.clone();
            // a saved network that is out stays listed, so it can be seen and changed
            if let Some(c) = &chosen
                && !all.contains(c)
            {
                all.push(c.clone());
            }
            let pick = |value: Option<String>| {
                let me = me.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    if let Some(me) = me.upgrade() {
                        let value = value.clone();
                        me.update(cx, |this, cx| this.set_control(|c| c.osc_interface = value, cx));
                    }
                }
            };
            menu = menu.item(PopupMenuItem::new("This Mac only").checked(chosen.is_none()).on_click(pick(None)));
            for n in all {
                menu = menu.item(
                    PopupMenuItem::new(lightair_platform::net::interface_label(&n))
                        .checked(chosen.as_ref() == Some(&n))
                        .on_click(pick(Some(n.clone()))),
                );
            }
            menu
        }
    });
    let allowed = lightair_remote::osc::parse_allow(&c.osc_allow);
    let (allow_sub, amber) = if c.osc_allow.trim().is_empty() {
        ("Anyone who can reach it".to_string(), false)
    } else if blocked > 0 {
        (format!("{} allowed · {blocked} blocked", allowed.len()), true)
    } else {
        (format!("{} allowed", allowed.len()), false)
    };
    let tip = "Listen on chooses who can reach OSC at all: this Mac only, or the devices on one network. Allowed senders narrows it to the addresses you list (separated by commas). Anyone allowed can switch scenes and stop recordings, and there is no password, so list your control devices when Lightair is on a network you share.";
    let listen = row_status("Listen on", &sub, tip, menu);
    let listen = match error {
        // the row's one red line stands where its sub line would be
        Some(e) => row_status(
            "Listen on",
            "",
            tip,
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_size(px(11.)).text_color(tok::error()).child(e))
                .child(
                    Button::new("osc-listen-err")
                        .label(match &chosen {
                            Some(n) => format!("{} (not connected)", lightair_platform::net::interface_label(n)),
                            None => String::new(),
                        })
                        .xsmall()
                        .outline()
                        .dropdown_caret(true)
                        .dropdown_menu({
                            let me = cx.entity().downgrade();
                            move |menu, _, _| {
                                let me = me.clone();
                                menu.item(PopupMenuItem::new("This Mac only").on_click(move |_, _, cx| {
                                    if let Some(me) = me.upgrade() {
                                        me.update(cx, |this, cx| this.set_control(|c| c.osc_interface = None, cx));
                                    }
                                }))
                            }
                        }),
                ),
        ),
        _ => listen,
    };
    div().flex().flex_col().gap_1p5().child(listen).child(row_status(
        "Allowed senders",
        &allow_sub,
        tip,
        div()
            .flex()
            .items_center()
            .gap_2()
            .children(amber.then(|| div().size(px(6.)).rounded_full().bg(tok::warn())))
            .children(allow_field.map(|f| div().w(px(210.)).child(Input::new(&f).small()))),
    ))
}
