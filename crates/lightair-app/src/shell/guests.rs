//! Remote guests in the Studio (docs/plans/remote-guests.md): Add › Guest, the Invite a guest
//! sheet, the Guest section of the Inspector and the guest's dot in Layers. The server, the
//! media and the return sound are `lightair_host::guests`; this is what the host sees and does:
//! copy the link, admit or turn away who's waiting, choose the camera's and microphone's quality
//! and what the guest hears, stop the link.
//!
//! While any guest asks for it, the program is drawn small a few times a second and sent to
//! them as a JPEG (the picture in their page's corner).

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests as host;
use lightair_host::guests::Phase;
use lightair_model::{Command, Id, Source};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::{self, tok};

pub(super) const KIND: &str = host::KIND;

/// The program's width as guests see it.
const PICTURE_WIDTH: usize = 480;

pub(super) struct GuestSheet {
    source: Id,
    name: Entity<InputState>,
    error: Option<String>,
    copied: Option<Instant>,
    _events: Subscription,
}

/// The program drawn for guests while they ask for it.
struct Pump {
    #[cfg(any(target_os = "macos", windows))]
    preview: lightair_preview::Preview,
    seen: u64,
    used: Instant,
    encoding: bool,
}

thread_local! {
    static PUMP: RefCell<Option<Pump>> = const { RefCell::new(None) };
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

fn with(settings: &Value, key: &str, value: Value) -> Value {
    let mut s = settings.clone();
    if !s.is_object() {
        s = json!({});
    }
    s[key] = value;
    s
}

/// The host's name for the joining page ("Maya is waiting for you").
fn host_name() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/id").arg("-F").output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if let Some(first) = name.split_whitespace().next() {
            return first.to_string();
        }
    }
    std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default()
}

/// What a guest's state reads as: its dot, its line.
fn state_line(source: &Source) -> (Hsla, String, Option<Phase>) {
    let status = host::service().status(&source.id.to_string());
    let label = source.name.as_str();
    let Some(st) = status else { return (tok::text_tertiary(), "No link yet".into(), None) };
    let who = st.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| label.to_string());
    let line = match st.phase {
        Phase::Waiting => format!("Waiting for {label} to open the link"),
        Phase::Knocking => format!("{who} is waiting to join"),
        Phase::Joining => format!("{who} is joining…"),
        Phase::Live => {
            let mut parts = vec![format!("{who} is here")];
            if let Some(h) = host::picture_height(source.id) {
                parts.push(format!("{h}p"));
            }
            if let Some(ms) = st.rtt_ms {
                parts.push(format!("{ms} ms"));
            }
            parts.join(" · ")
        }
        Phase::Reconnecting => "Reconnecting…".to_string(),
        Phase::Left => format!("{who} left"),
        Phase::Ended => "This link has ended".to_string(),
    };
    let dot = match st.phase {
        Phase::Live => tok::ok(),
        Phase::Knocking | Phase::Reconnecting => tok::warn(),
        _ => tok::text_tertiary(),
    };
    (dot, line, Some(st.phase))
}

impl StudioWindow {
    /// Adds a Guest layer (with its sound's track), makes its link and opens the invite.
    pub(super) fn add_guest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.studio.read(cx).workspace().sources.values().filter(|s| s.kind == KIND).count();
        let name = if n == 0 { "Guest".to_string() } else { format!("Guest {}", n + 1) };
        if let Some(source) =
            self.add_placed_object(&name, KIND, host::default_settings(), (1280.0, 720.0), (0.5, 0.5), true, cx)
        {
            let error = self.make_guest_link(source, &name, &host::default_settings(), cx).err();
            self.open_guest_sheet(source, window, cx);
            if let Some(s) = &mut self.guest_sheet {
                s.error = error;
            }
        }
    }

    /// A new link for a guest source (any old one stops working).
    fn make_guest_link(
        &mut self,
        source: Id,
        name: &str,
        settings: &Value,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let show = self.studio.read(cx).workspace().name.clone();
        let guests = host::service();
        guests.set_show(&show, &host_name());
        let made = guests.invite(&source.to_string(), host::invite_settings(name, settings));
        self.run_guests(cx);
        cx.notify();
        made
    }

    pub(super) fn open_guest_sheet(&mut self, source: Id, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.studio.read(cx).workspace().sources.get(&source).map(|s| s.name.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| s.set_value(name, window, cx));
        let events = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let typed = input.read(cx).value().trim().to_string();
                this.rename_guest(source, &typed, cx);
            }
        });
        self.guest_sheet = Some(GuestSheet { source, name: input, error: None, copied: None, _events: events });
        self.run_guests(cx);
        cx.notify();
    }

    pub(super) fn close_guest_sheet(&mut self, cx: &mut Context<Self>) {
        if let Some(sheet) = self.guest_sheet.take() {
            let typed = sheet.name.read(cx).value().trim().to_string();
            self.rename_guest(sheet.source, &typed, cx);
        }
        cx.notify();
    }

    fn rename_guest(&mut self, source: Id, name: &str, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(s) = workspace.sources.get(&source) else { return };
        if name.is_empty() || name == s.name {
            return;
        }
        self.exec(Command::RenameSource { source, name: name.to_string() }, cx);
        host::service().update(&source.to_string(), host::invite_settings(name, &s.settings));
    }

    fn copy_guest_link(&mut self, source: Id, cx: &mut Context<Self>) {
        if let Some(link) = host::service().link(&source.to_string()) {
            cx.write_to_clipboard(ClipboardItem::new_string(link));
            if let Some(s) = self.guest_sheet.as_mut().filter(|s| s.source == source) {
                s.copied = Some(Instant::now());
            }
            cx.notify();
        }
    }

    fn renew_guest_link(&mut self, source: Id, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(s) = workspace.sources.get(&source) else { return };
        let made = self.make_guest_link(source, &s.name.clone(), &s.settings.clone(), cx);
        if let Some(sheet) = self.guest_sheet.as_mut().filter(|x| x.source == source) {
            sheet.error = made.err();
        }
    }

    fn stop_guest_link(&mut self, source: Id, cx: &mut Context<Self>) {
        host::service().revoke(&source.to_string());
        cx.notify();
    }

    /// Keeps the guests' side up to date while any Guest source exists: redraws when a guest's
    /// state changes, follows the sources' names and settings, ends links whose source is gone,
    /// and draws the program for guests who ask for it. Ends itself once no Guest source is left.
    pub(super) fn run_guests(&mut self, cx: &mut Context<Self>) {
        if RUNNING.with(|r| r.replace(true)) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut generation = u64::MAX;
            let mut ticks = 0u64;
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                ticks += 1;
                let go_on = this
                    .update(cx, |this, cx| {
                        let now = host::generation();
                        if now != generation {
                            generation = now;
                            cx.notify();
                        }
                        if ticks.is_multiple_of(10) && !this.sync_guests(cx) {
                            return false;
                        }
                        this.pump_picture(cx);
                        true
                    })
                    .unwrap_or(false);
                if !go_on {
                    RUNNING.with(|r| r.set(false));
                    PUMP.with(|p| p.borrow_mut().take());
                    return;
                }
            }
        })
        .detach();
    }

    /// Links follow their sources (names, quality); a link whose source is gone ends. False when
    /// no Guest source is left.
    fn sync_guests(&mut self, cx: &mut Context<Self>) -> bool {
        let workspace = self.studio.read(cx).workspace().clone();
        let guests = host::service();
        let mut any = false;
        for s in workspace.sources.values().filter(|s| s.kind == KIND) {
            any = true;
            let key = s.id.to_string();
            if guests.invited(&key) {
                guests.update(&key, host::invite_settings(&s.name, &s.settings));
            }
        }
        // links of guests whose source was removed (the source's id is the key)
        for key in guests_keys(&workspace) {
            guests.forget(&key);
        }
        guests.set_show(&workspace.name, &host_name());
        any || self.guest_sheet.is_some()
    }

    /// The program for guests: drawn small a few times a second while any asks for it.
    fn pump_picture(&mut self, cx: &mut Context<Self>) {
        let guests = host::service();
        if !guests.wants_picture() {
            PUMP.with(|p| {
                let mut p = p.borrow_mut();
                if p.as_ref().is_some_and(|p| p.used.elapsed() > Duration::from_secs(10)) {
                    *p = None;
                }
            });
            return;
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let picture = PUMP.with(|p| {
                let mut p = p.borrow_mut();
                let pump = p.get_or_insert_with(|| {
                    let preview = lightair_preview::Preview::attach();
                    preview.compose_program();
                    preview.set_rate(Some(10));
                    Pump { preview, seen: 0, used: Instant::now(), encoding: false }
                });
                pump.used = Instant::now();
                let frames = pump.preview.frames();
                if pump.encoding || frames == pump.seen {
                    return None;
                }
                pump.seen = frames;
                let frame = pump.preview.latest_frame()?;
                let rgba = lightair_preview::frame_rgba(&frame, PICTURE_WIDTH)?;
                pump.encoding = true;
                Some(rgba)
            });
            if let Some((w, h, rgba)) = picture {
                cx.spawn(async move |_, cx| {
                    let jpeg = cx.background_executor().spawn(async move { jpeg(w, h, rgba) }).await;
                    if let Some(j) = jpeg {
                        host::service().set_picture(j);
                    }
                    PUMP.with(|p| {
                        if let Some(p) = p.borrow_mut().as_mut() {
                            p.encoding = false;
                        }
                    });
                })
                .detach();
            }
        }
        let _ = cx;
    }

    /// The check driver's guest commands (test copies only).
    pub(super) fn guest_check(&mut self, cmd: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if cmd == "guest-add" {
            self.add_guest(window, cx);
            return;
        }
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(source) =
            workspace.sources.values().find(|s| s.kind == KIND && (name.is_empty() || s.name == name)).cloned()
        else {
            tracing::warn!("CHECK no guest source");
            return;
        };
        let key = source.id.to_string();
        match cmd {
            "guest-admit" => host::service().admit(&key),
            "guest-decline" => host::service().decline(&key),
            "guest-stop" => self.stop_guest_link(source.id, cx),
            "guest-copy" => {
                self.copy_guest_link(source.id, cx);
                tracing::info!(link = ?host::service().link(&key), "CHECK guest link");
            }
            _ => {
                let (_, line, phase) = state_line(&source);
                tracing::info!(?phase, line, height = ?host::picture_height(source.id), "CHECK guest state");
            }
        }
        cx.notify();
    }

    /// [`Self::segmented`] with labels made at run time.
    fn labelled_segments(
        &self,
        id: &'static str,
        options: Vec<(SharedString, Command, bool)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = div().flex().min_w_0().gap_0p5().p_0p5().rounded(px(6.)).bg(tok::bg_raised());
        for (i, (label, cmd, on)) in options.into_iter().enumerate() {
            row = row.child(
                div()
                    .id((id, i))
                    .flex_auto()
                    .px_2()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .py_1()
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                    .when(!on, |d| d.text_color(tok::text_tertiary()).hover(|d| d.text_color(tok::text_secondary())))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !on {
                            this.exec(cmd.clone(), cx)
                        }
                    })),
            );
        }
        row
    }

    /// The Guest section of the Inspector.
    pub(super) fn guest_section(&self, source: &Source, cx: &mut Context<Self>) -> AnyElement {
        let id = source.id;
        let s = source.settings.clone();
        let (dot, line, phase) = state_line(source);
        let label = |text: &'static str| {
            div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(text)
        };
        let camera = s["camera"].as_str().unwrap_or("720p").to_string();
        let mic = s["microphone"].as_str().unwrap_or("voice").to_string();
        let hears = host::Hears::from_settings(&s);
        let set = |key: &'static str, value: &'static str| Command::SetSourceSettings {
            source: id,
            settings: with(&s, key, json!(value)),
        };
        let everyone: SharedString = format!("Everyone but {}", source.name).into();
        let linked = host::service().invited(&id.to_string());

        let status = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_secondary()).child(line))
            .when(phase == Some(Phase::Knocking), |d| {
                d.child(Button::new("guest-admit").label("Admit").xsmall().primary().on_click(cx.listener(
                    move |_, _, _, cx| {
                        host::service().admit(&id.to_string());
                        cx.notify();
                    },
                )))
                .child(Button::new("guest-decline").label("Decline").xsmall().ghost().on_click(
                    cx.listener(move |_, _, _, cx| {
                        host::service().decline(&id.to_string());
                        cx.notify();
                    }),
                ))
            });
        let row = |name: &'static str, control: AnyElement, info: Option<(&'static str, SharedString)>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(label(name))
                .child(div().flex_1().min_w_0().child(control))
                .children(info.map(|(i, t)| ui::info(i, t)))
        };
        let quality = self.segmented(
            "guest-camera",
            vec![
                ("480p", set("camera", "480p"), camera == "480p"),
                ("720p", set("camera", "720p"), camera == "720p"),
                ("1080p", set("camera", "1080p"), camera == "1080p"),
            ],
            cx,
        );
        let microphone = self.segmented(
            "guest-microphone",
            vec![
                ("Voice", set("microphone", "voice"), mic != "music"),
                ("Music", set("microphone", "music"), mic == "music"),
            ],
            cx,
        );
        let hears_row = self.labelled_segments(
            "guest-hears",
            vec![
                (everyone, set("hears", "everyone"), hears == host::Hears::Everyone),
                ("Program".into(), set("hears", "program"), hears == host::Hears::Program),
                ("Silence".into(), set("hears", "silence"), hears == host::Hears::Silence),
            ],
            cx,
        );
        let hears_tip: SharedString = format!(
            "{0} hears the program and every other voice, but not their own, so there is no echo. This is set up for you; change it only to send something else, such as the program mix or silence.",
            source.name
        )
        .into();
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .when(linked, |d| {
                d.child(
                    Button::new("guest-copy")
                        .label("Copy link")
                        .xsmall()
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| this.copy_guest_link(id, cx))),
                )
            })
            .when(!linked, |d| {
                d.child(
                    Button::new("guest-new-link")
                        .label("New link")
                        .xsmall()
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| this.renew_guest_link(id, cx))),
                )
            })
            .child(
                Button::new("guest-invite")
                    .label("Invite…")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| this.open_guest_sheet(id, window, cx))),
            )
            .child(div().flex_1())
            .when(linked, |d| {
                d.child(
                    Button::new("guest-remove")
                        .label(if matches!(phase, Some(Phase::Waiting) | None) { "Stop link" } else { "Remove" })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| this.stop_guest_link(id, cx))),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap_2p5()
            .child(status)
            .child(row(
                "Camera",
                quality.into_any_element(),
                Some((
                    "guest-camera-info",
                    "The most the guest sends. Lower is steadier on a weak connection; the guest's browser lowers it by itself if the connection struggles.".into(),
                )),
            ))
            .child(row(
                "Microphone",
                microphone.into_any_element(),
                Some((
                    "guest-mic-info",
                    "Voice cleans up the sound and keeps it steady for talking. Music sends it as it is, for singing or an instrument.".into(),
                )),
            ))
            // the choices' names are long: the row under its label, the whole width
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(label("Hears"))
                            .child(div().flex_1())
                            .child(ui::info("guest-hears-info", hears_tip)),
                    )
                    .child(hears_row),
            )
            .child(actions)
            .into_any_element()
    }

    /// The Invite a guest sheet, while open.
    pub(super) fn guest_sheet_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.guest_sheet.as_ref()?;
        let id = sheet.source;
        let workspace = self.studio.read(cx).workspace();
        let source = workspace.sources.get(&id)?.clone();
        let s = source.settings.clone();
        let (dot, line, phase) = state_line(&source);
        let link = host::service().link(&id.to_string());
        let camera = s["camera"].as_str().unwrap_or("720p").to_string();
        let mic = s["microphone"].as_str().unwrap_or("voice").to_string();
        let set = |key: &'static str, value: &'static str| Command::SetSourceSettings {
            source: id,
            settings: with(&s, key, json!(value)),
        };
        let joined = matches!(phase, Some(Phase::Joining | Phase::Live | Phase::Reconnecting | Phase::Knocking));
        let copied = sheet.copied.is_some_and(|t| t.elapsed() < Duration::from_secs(2));

        let label = |text: &'static str| {
            div().w(px(96.)).flex_none().text_size(px(12.5)).text_color(tok::text_secondary()).child(text)
        };
        let row = |name: &'static str, control: AnyElement, info: Option<(&'static str, &'static str)>| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_h(px(28.))
                .child(label(name))
                .child(div().flex_1().min_w_0().child(control))
                .child(match info {
                    Some((i, t)) => ui::info(i, t).into_any_element(),
                    None => div().w(px(12.)).flex_none().into_any_element(),
                })
        };
        let link_row = div()
            .flex()
            .gap_2()
            .child(
                div()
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
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(link.clone().unwrap_or_else(|| "No link: this invite was stopped".into())),
                    ),
            )
            .child(match link {
                Some(_) => Button::new("guest-sheet-copy")
                    .label(if copied { "Copied" } else { "Copy link" })
                    .icon(ui::icon(if copied { "check" } else { "copy" }))
                    .small()
                    .primary()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_guest_link(id, cx);
                        // the label goes back by itself
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(2100)).await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }))
                    .into_any_element(),
                None => Button::new("guest-sheet-new")
                    .label("New link")
                    .small()
                    .primary()
                    .on_click(cx.listener(move |this, _, _, cx| this.renew_guest_link(id, cx)))
                    .into_any_element(),
            });
        let pill = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(28.))
            .px(px(10.))
            .py_1()
            .rounded(px(6.))
            .bg(tok::bg_app())
            .child(div().flex_none().size(px(8.)).rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_secondary()).child(line))
            .when(phase == Some(Phase::Knocking), |d| {
                d.child(Button::new("guest-sheet-decline").label("Decline").xsmall().ghost().on_click(cx.listener(
                    move |_, _, _, cx| {
                        host::service().decline(&id.to_string());
                        cx.notify();
                    },
                )))
                .child(Button::new("guest-sheet-admit").label("Admit").xsmall().primary().on_click(
                    cx.listener(move |_, _, _, cx| {
                        host::service().admit(&id.to_string());
                        cx.notify();
                    }),
                ))
            });
        let remove_label: SharedString =
            if joined { format!("Remove {}", source.name).into() } else { "Stop invite".into() };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .when(link.is_some(), |d| {
                d.child(
                    Button::new("guest-sheet-stop")
                        .label(remove_label)
                        .small()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| this.stop_guest_link(id, cx))),
                )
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
            .gap(px(14.))
            .p_4()
            .child(row(
                "Name",
                Input::new(&sheet.name).small().into_any_element(),
                Some(("guest-sheet-name-info", "Shown to you in Layers and the mixer. The guest can change it on the joining page.")),
            ))
            .child(link_row)
            .child(div().h(px(1.)).bg(tok::border()))
            .child(row(
                "Camera",
                self.segmented(
                    "guest-sheet-camera",
                    vec![
                        ("480p", set("camera", "480p"), camera == "480p"),
                        ("720p", set("camera", "720p"), camera == "720p"),
                        ("1080p", set("camera", "1080p"), camera == "1080p"),
                    ],
                    cx,
                )
                .into_any_element(),
                Some((
                    "guest-sheet-camera-info",
                    "The most the guest sends. Lower is steadier on a weak connection; the guest's browser lowers it by itself if the connection struggles.",
                )),
            ))
            .child(row(
                "Microphone",
                self.segmented(
                    "guest-sheet-mic",
                    vec![("Voice", set("microphone", "voice"), mic != "music"), ("Music", set("microphone", "music"), mic == "music")],
                    cx,
                )
                .into_any_element(),
                Some((
                    "guest-sheet-mic-info",
                    "Voice cleans up the sound and keeps it steady for talking. Music sends it as it is, for singing or an instrument.",
                )),
            ))
            .child(pill)
            .children(sheet.error.clone().map(|e| div().text_size(px(12.)).text_color(tok::error()).child(e)));
        let header = div()
            .h(px(48.))
            .flex()
            .items_center()
            .gap_1p5()
            .px_4()
            .border_b_1()
            .border_color(tok::border())
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Invite a guest"))
            .child(ui::info(
                "guest-sheet-info",
                "The guest opens the link in a browser on this network. From elsewhere, your router must forward TCP port 4470 and UDP ports 4471 to 4478 to this computer, and the link's address must be your public one. Their browser may warn that the page's certificate isn't from an authority: it's this computer's own, and they can go on to the page.",
            ))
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
                        .w(px(460.))
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(header)
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

/// Keys of links whose source isn't in the workspace any more.
fn guests_keys(workspace: &lightair_model::Workspace) -> Vec<String> {
    host::service()
        .keys()
        .into_iter()
        .filter(|k| host::id_of(k).is_none_or(|id| !workspace.sources.contains_key(&id)))
        .collect()
}

/// A guest layer's state in Layers: a dot, its line on hover.
pub(super) fn row_dot(source: &Source, i: usize) -> AnyElement {
    let (dot, line, _) = state_line(source);
    div()
        .id(("guest-dot", i))
        .flex_none()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(7.)).rounded_full().bg(dot))
        .tooltip(ui::tip(line))
        .into_any_element()
}

#[cfg(any(target_os = "macos", windows))]
fn jpeg(w: usize, h: usize, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba)?;
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&rgb).ok()?;
    Some(out)
}
