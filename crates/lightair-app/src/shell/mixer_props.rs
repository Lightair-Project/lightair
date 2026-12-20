//! Mixer strips in the Inspector (docs/plans/audio-engine.md, "Mixer UI"): a track's routing,
//! pan, trim and sends; buses, mixes and the master with their effects.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{AudioMix, Bus, Command, Id, MixerStrip, Route, Send, TalkMode, Track, Workspace};

use super::StudioWindow;
use crate::ui::{self, tok};

/// The outputs a mix can also play on (name, id), the system's listed again every few seconds
/// on a thread of their own (listing them takes milliseconds per device).
static OUTPUT_DEVICES: crate::slow::Slow<Vec<(String, String)>> =
    crate::slow::Slow::new(std::time::Duration::from_secs(5), |_| lightair_host::monitoring::devices());

/// A row of choices: (label, chosen, what choosing runs).
fn choices(id: &'static str, options: Vec<(String, bool, Command)>, cx: &mut Context<StudioWindow>) -> Div {
    let mut row = div().flex().flex_wrap().gap_1();
    for (n, (label, on, cmd)) in options.into_iter().enumerate() {
        row = row.child(
            div()
                .id((id, n))
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .min_w_0()
                .rounded(px(5.))
                .text_size(px(11.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !on {
                        this.exec(cmd.clone(), cx)
                    }
                })),
        );
    }
    row
}

fn labelled(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(72.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(label))
        .child(div().flex_1().min_w_0().child(control))
}

/// The Recording rows (docs/plans/bake.md): REC for the mode the Record button is in (`raw`), and
/// for a track Bake under it, growing in once REC is lit: as heard, or the clean input with what
/// goes to the Editor beside it (`carried`).
type Flip = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

fn recording_rows(
    key: &'static str,
    raw: bool,
    rec: bool,
    flip_rec: impl Fn(&mut Window, &mut App) + 'static,
    bake: Option<(bool, Vec<String>, Flip)>,
) -> Div {
    let line = |t: String| div().text_size(px(11.)).text_color(tok::text_tertiary()).child(t);
    let switch_row = |id: &'static str, on: bool, what: &'static str| {
        div().flex().items_center().gap_2().child(super::settings::switch(id, on)).child(
            div().text_size(px(12.)).text_color(tok::text_secondary()).child(what),
        )
    };
    let mut d = div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .pt_1()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tok::text_tertiary())
                .child("RECORDING"),
        )
        .child(labelled(
            "REC",
            switch_row(key, rec, if raw { "in raw recordings" } else { "in recordings" })
                .id(key)
                .on_click(move |_, window, cx| flip_rec(window, cx)),
        ));
    if let Some((on, carried, flip)) = bake {
        d = d.child(crate::ui::motion::reveal("rec-bake", 8., rec, move || {
            let flip = flip.clone();
            let mut col = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(labelled(
                    "Bake",
                    switch_row("rec-bake-switch", on, if on { "what you hear" } else { "the clean input" })
                        .id("rec-bake-row")
                        .on_click(move |_, window, cx| flip(window, cx)),
                ));
            if on {
                col = col.child(line(
                    "The file has this strip as you hear it: effects, trim, polarity, mono, sync, fader and pan. Opened in the Editor, its track starts plain."
                        .into(),
                ));
            } else {
                col = col
                    .child(line(
                        "The file is the clean input. This strip goes with it to the Editor's track, so it sounds the same and stays editable:"
                            .into(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .px_2p5()
                            .py_2()
                            .rounded(px(6.))
                            .bg(tok::bg_raised())
                            .children(carried.iter().map(|t| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_secondary())
                                    .child(div().size(px(6.)).rounded_full().bg(tok::ok()))
                                    .child(t.clone())
                            })),
                    );
            }
            col
        }));
    }
    d
}

/// What an unbaked track's file carries to the Editor, line by line.
fn carried_lines(t: &Track) -> Vec<String> {
    let mut v: Vec<String> = t.effects.iter().filter(|e| e.enabled).map(|e| {
        if e.kind == "audio.plugin" { format!("{} · plugin", e.name) } else { e.name.clone() }
    }).collect();
    if t.trim_db.abs() >= 0.05 {
        v.push(format!("Trim {:+.1} dB", t.trim_db));
    }
    let pan = if t.pan.abs() < 0.005 {
        "C".to_string()
    } else if t.pan < 0.0 {
        format!("L{:.0}", -t.pan * 100.0)
    } else {
        format!("R{:.0}", t.pan * 100.0)
    };
    v.push(format!("Fader {:.1} dB · Pan {pan}", t.volume_db));
    let mut rest = Vec::new();
    if t.invert {
        rest.push("polarity".to_string());
    }
    if t.mono {
        rest.push("mono".to_string());
    }
    if t.sync_ms > 0 {
        rest.push(format!("sync {} ms", t.sync_ms));
    }
    if !rest.is_empty() {
        let s = rest.join(", ");
        let mut c = s.chars();
        v.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
    }
    v
}

fn header(icon: &'static str, name: String, kind: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .py_2()
        .child(ui::icon(icon).size(px(16.)).text_color(tok::text_secondary()))
        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(name))
        .child(div().flex_none().text_size(px(10.)).text_color(tok::text_tertiary()).child(kind))
}

/// The tracks' keys to register: (track, push to talk or mute (true) or mute (false), keys).
pub(super) fn track_keys(workspace: &Workspace) -> Vec<(Id, bool, String)> {
    let mut keys = Vec::new();
    for t in &workspace.tracks {
        if let Some(k) = t.talk_keys.clone().filter(|_| t.talk != TalkMode::Always) {
            keys.push((t.id, true, k));
        }
        if let Some(k) = t.mute_keys.clone() {
            keys.push((t.id, false, k));
        }
    }
    keys
}

fn talk_label(mode: TalkMode) -> &'static str {
    match mode {
        TalkMode::Always => "Always on",
        TalkMode::PushToTalk => "Push to talk",
        TalkMode::PushToMute => "Push to mute",
    }
}

impl StudioWindow {
    /// On the window's timer: the tracks' keys registered (only when they changed).
    pub(super) fn sync_track_keys(&mut self, cx: &mut Context<Self>) {
        crate::shortcuts::set_track_keys(track_keys(self.studio.read(cx).workspace()));
    }

    /// A track's key pressed (in any app): its push to talk held (on Windows, which says nothing
    /// when a key is let go: switched on and off), its push to mute held, or its mute toggled.
    pub(super) fn track_key_pressed(&mut self, i: u16, cx: &mut Context<Self>) {
        let Some((track, talk)) = crate::shortcuts::track_key_for(i) else { return };
        if talk {
            let held = cfg!(target_os = "macos") || !lightair_host::audio_host::talk_key_held(track);
            lightair_host::audio_host::hold_talk_key(track, held);
            cx.notify();
            return;
        }
        let Some(t) = self.studio.read(cx).workspace().track(track).map(|t| (**t).clone()) else { return };
        self.exec(Command::UpdateTrack { track: Track { muted: !t.muted, ..t } }, cx);
    }

    /// A key let go (in any app): a track's push to talk or push to mute lets go.
    pub(super) fn track_key_released(&mut self, action: crate::shortcuts::GlobalAction, cx: &mut Context<Self>) {
        if let crate::shortcuts::GlobalAction::TrackKey(i) = action
            && let Some((track, true)) = crate::shortcuts::track_key_for(i)
        {
            lightair_host::audio_host::hold_talk_key(track, false);
            cx.notify();
        }
    }

    /// The keys pressed for a track's key (`track_key_capture`): checked against every other
    /// global shortcut and what the system already has.
    pub(super) fn capture_track_key(&mut self, k: &Keystroke, cx: &mut Context<Self>) {
        let Some((track, talk)) = self.track_key_capture else { return };
        if k.key == "escape" {
            self.track_key_capture = None;
            cx.notify();
            return;
        }
        let Some(keys) = super::settings::keystroke_keys(k) else { return };
        let shown = crate::shortcuts::display(&keys);
        if crate::shortcuts::parse(&keys).is_none() {
            self.shortcut_note = Some(if cfg!(windows) {
                "Use Ctrl or Alt with a letter or number, or an F key.".into()
            } else {
                "Use ⌘, ⌃ or ⌥ with a letter or number, or an F key.".into()
            });
            cx.notify();
            return;
        }
        self.track_key_capture = None;
        if let Some(what) = crate::shortcuts::held_by(&keys, (track, talk)) {
            self.shortcut_note = Some(format!("{shown} is already {what}."));
            cx.notify();
            return;
        }
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(t) = workspace.track(track).map(|t| (**t).clone()) else { return };
        let next = if talk {
            Track { talk_keys: Some(keys.clone()), ..t }
        } else {
            Track { mute_keys: Some(keys.clone()), ..t }
        };
        // the system may refuse it (another app has it)
        let mut list = track_keys(&workspace);
        list.retain(|(id, k, _)| (*id, *k) != (track, talk));
        list.push((track, talk, keys.clone()));
        let index = (list.len() - 1) as u16;
        let refused = crate::shortcuts::set_track_keys(list);
        if refused.contains(&crate::shortcuts::GlobalAction::TrackKey(index)) {
            crate::shortcuts::set_track_keys(track_keys(&workspace));
            self.shortcut_note = Some(format!("{shown} is taken by {} or another app.", ui::OS));
            cx.notify();
            return;
        }
        self.shortcut_note = None;
        self.exec(Command::UpdateTrack { track: next }, cx);
    }

    /// A track's key (push to talk or mute, or mute): what it is, Set or Change, and clear.
    /// `in_settings`: shown in Settings (which keeps the keyboard while a key is chosen).
    pub(super) fn track_key_control(
        &self,
        track: &Track,
        talk: bool,
        in_settings: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let keys = if talk { track.talk_keys.clone() } else { track.mute_keys.clone() };
        let capturing = self.track_key_capture == Some((track.id, talk));
        let id = track.id;
        let n = (track.id.0.as_u128() as u64).wrapping_add(talk as u64);
        let clear = {
            let t = track.clone();
            if talk { Track { talk_keys: None, ..t } } else { Track { mute_keys: None, ..t } }
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(if capturing {
                div().text_size(px(12.)).text_color(tok::warn()).child("Press keys… (Esc cancels)")
            } else {
                div()
                    .text_size(px(12.))
                    .font_family(crate::ui::MONO)
                    .text_color(if keys.is_some() { tok::text() } else { tok::text_tertiary() })
                    .child(keys.as_deref().map(crate::shortcuts::display).unwrap_or_else(|| "—".into()))
            })
            .child(
                Button::new(("set-track-key", n))
                    .label(if keys.is_some() { "Change" } else { "Set" })
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.track_key_capture = Some((id, talk));
                        this.shortcut_note = None;
                        // the keys pressed next come here (`_shortcut_keys`)
                        let focus = if in_settings { this.settings_focus.clone() } else { this.focus.clone() };
                        window.focus(&focus, cx);
                        cx.notify();
                    })),
            )
            .when(keys.is_some(), |d| {
                d.child(Button::new(("clear-track-key", n)).icon(ui::icon("x")).xsmall().ghost().on_click(
                    cx.listener(move |this, _, _, cx| this.exec(Command::UpdateTrack { track: clear.clone() }, cx)),
                ))
            })
    }

    /// Where a strip's output goes: Program, a bus (not itself or one that feeds it), or nowhere.
    fn route_choices(
        &self,
        workspace: &Workspace,
        own: Option<Id>,
        current: Route,
        set: impl Fn(Route) -> Command,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut options = vec![("Master".to_string(), current == Route::Master, set(Route::Master))];
        for b in &workspace.audio.buses {
            if Some(b.id) == own {
                continue;
            }
            options.push((b.name.clone(), current == Route::Bus(b.id), set(Route::Bus(b.id))));
        }
        options.push(("Sends only".to_string(), current == Route::None, set(Route::None)));
        choices("route", options, cx)
    }

    /// Sends to each mix: on/off, level, before or after the fader.
    fn sends_rows(
        &self,
        workspace: &Workspace,
        key: Id,
        sends: &[Send],
        set: impl Fn(Vec<Send>) -> Command + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut col = div().flex().flex_col().gap_1p5();
        if workspace.audio.mixes.is_empty() {
            return col.child(div().flex().child(ui::info(
                "sends-empty-tip",
                "Add a mix in the mixer (+) to send to headphones, a VOD track or a guest.",
            )));
        }
        for (n, mix) in workspace.audio.mixes.iter().enumerate() {
            let current = sends.iter().find(|s| s.mix == mix.id).copied();
            let others: Vec<Send> = sends.iter().filter(|s| s.mix != mix.id).copied().collect();
            let toggle = {
                let mut next = others.clone();
                if current.is_none() {
                    next.push(Send { mix: mix.id, level_db: 0.0, pre_fader: false });
                }
                set(next)
            };
            let mut row = div().flex().items_center().gap_2().child(
                super::settings::switch(("send-on", n), current.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| this.exec(toggle.clone(), cx))),
            );
            row = row.child(div().w(px(64.)).flex_none().truncate().text_size(px(12.)).child(mix.name.clone()));
            if let Some(s) = current {
                let (others2, set2) = (others.clone(), set.clone());
                let slider = self.slider(
                    format!("send:{key}:{}", mix.id),
                    (-60.0, 6.0, 0.5),
                    s.level_db,
                    move |v| {
                        let mut next = others2.clone();
                        next.push(Send { level_db: v, ..s });
                        set2(next)
                    },
                    cx,
                );
                let flip = {
                    let mut next = others.clone();
                    next.push(Send { pre_fader: !s.pre_fader, ..s });
                    set(next)
                };
                row = row
                    .child(div().flex_1().min_w_0().child(slider))
                    .child(
                        div()
                            .w(px(46.))
                            .flex_none()
                            .text_right()
                            .text_size(px(11.))
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_secondary())
                            .child(format!("{:+.1}", s.level_db)),
                    )
                    .child(
                        div()
                            .id(("send-pre", n))
                            .px_1p5()
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .text_size(px(10.))
                            .cursor_pointer()
                            .bg(if s.pre_fader { tok::bg_selected() } else { tok::bg_raised() })
                            .text_color(if s.pre_fader { tok::text() } else { tok::text_tertiary() })
                            .child("PRE")
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(flip.clone(), cx))),
                    );
            } else {
                row = row.child(div().flex_1());
            }
            col = col.child(row);
        }
        col
    }

    /// A track's place in the mix: output, pan, trim, polarity, mono, sends.
    pub(super) fn track_routing(&self, workspace: &Workspace, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let t = track.clone();
        let upd = move |f: &dyn Fn(&mut Track)| {
            let mut n = t.clone();
            f(&mut n);
            Command::UpdateTrack { track: n }
        };
        let route = {
            let t = track.clone();
            self.route_choices(
                workspace,
                None,
                track.route,
                move |r| Command::UpdateTrack { track: Track { route: r, ..t.clone() } },
                cx,
            )
        };
        let pan = {
            let t = track.clone();
            self.slider(
                format!("pan:{}", track.id),
                (-1.0, 1.0, 0.01),
                track.pan,
                move |v| Command::UpdateTrack { track: Track { pan: v, ..t.clone() } },
                cx,
            )
        };
        let trim = {
            let t = track.clone();
            self.slider(
                format!("trim:{}", track.id),
                (-24.0, 24.0, 0.5),
                track.trim_db,
                move |v| Command::UpdateTrack { track: Track { trim_db: v, ..t.clone() } },
                cx,
            )
        };
        let sync = {
            let t = track.clone();
            let field = self.number_snapped(
                format!("sync:{}", track.id),
                div().into_any_element(),
                track.sync_ms.clamp(0, 1000) as f32,
                " ms",
                1.0,
                5.0,
                move |v| Command::UpdateTrack {
                    track: Track { sync_ms: v.round().clamp(0.0, 1000.0) as i32, ..t.clone() },
                },
                cx,
            );
            div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(field)).child(ui::info(
                "sync-info",
                "Holds this track's sound back to line up with a late picture, such as a capture card's.",
            ))
        };
        let (invert, mono) = (track.invert, track.mono);
        let flip_invert = upd(&|n: &mut Track| n.invert = !invert);
        let flip_mono = upd(&|n: &mut Track| n.mono = !mono);
        let sends = {
            let t = track.clone();
            self.sends_rows(
                workspace,
                track.id,
                &track.sends,
                move |s| Command::UpdateTrack { track: Track { sends: s, ..t.clone() } },
                cx,
            )
        };
        let pan_label = if track.pan.abs() < 0.005 {
            "C".to_string()
        } else if track.pan < 0.0 {
            format!("L{:.0}", -track.pan * 100.0)
        } else {
            format!("R{:.0}", track.pan * 100.0)
        };
        self.section("Mix", None, cx)
            .child(labelled("Output", route))
            .child(labelled(
                "Pan",
                div().flex().items_center().gap_2().child(div().flex_1().child(pan)).child(
                    div().w(px(36.)).text_right().text_size(px(11.)).font_family(crate::ui::MONO).child(pan_label),
                ),
            ))
            .child(labelled(
                "Trim",
                div().flex().items_center().gap_2().child(div().flex_1().child(trim)).child(
                    div()
                        .w(px(36.))
                        .text_right()
                        .text_size(px(11.))
                        .font_family(crate::ui::MONO)
                        .child(format!("{:+.1}", track.trim_db)),
                ),
            ))
            .child(labelled("Sync offset", sync))
            .child(self.talk_mode_control(track, cx))
            // the Key row grows open under Mic for push to talk or mute, and closes for always on
            .child(crate::ui::motion::reveal("track-key-row", 8., track.talk != TalkMode::Always, || {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(labelled("Key", self.track_key_control(track, true, false, cx)))
                    .when_some(self.shortcut_note.clone().filter(|_| self.track_key_capture.is_none()), |d, note| {
                        d.child(div().text_size(px(11.)).text_color(tok::warn()).child(note))
                    })
            }))
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div().flex().items_center().gap_2().text_size(px(12.)).child("Polarity").child(
                            super::settings::switch("track-invert", invert)
                                .on_click(cx.listener(move |this, _, _, cx| this.exec(flip_invert.clone(), cx))),
                        ),
                    )
                    .child(
                        div().flex().items_center().gap_2().text_size(px(12.)).child("Mono").child(
                            super::settings::switch("track-mono", mono)
                                .on_click(cx.listener(move |this, _, _, cx| this.exec(flip_mono.clone(), cx))),
                        ),
                    ),
            )
            .child(
                div()
                    .pt_1()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text_tertiary())
                    .child("SENDS"),
            )
            .child(sends)
            .child({
                let raw = workspace.outputs.recording.raw;
                let rec = if raw { track.record_raw } else { track.record };
                let (t1, t2, me1, me2) = (track.clone(), track.clone(), cx.entity().downgrade(), cx.entity().downgrade());
                let flip_rec = move |_: &mut Window, cx: &mut App| {
                    let track = if raw { Track { record_raw: !rec, ..t1.clone() } } else { Track { record: !rec, ..t1.clone() } };
                    let _ = me1.update(cx, |this, cx| this.exec(Command::UpdateTrack { track }, cx));
                };
                let bake = track.bake;
                let flip_bake: Flip = std::rc::Rc::new(move |_, cx| {
                    let track = Track { bake: !bake, ..t2.clone() };
                    let _ = me2.update(cx, |this, cx| this.exec(Command::UpdateTrack { track }, cx));
                });
                recording_rows("track-rec", raw, rec, flip_rec, Some((bake, carried_lines(track), flip_bake)))
            })
            .into_any_element()
    }

    /// A track's push to talk: always on, push to talk or push to mute (the Capture rows' dropdown,
    /// its ⓘ in the row's end slot).
    fn talk_mode_control(&self, track: &Track, cx: &mut Context<Self>) -> Div {
        let current = track.talk;
        let options = [TalkMode::Always, TalkMode::PushToTalk, TalkMode::PushToMute]
            .into_iter()
            .map(|mode| {
                (
                    talk_label(mode).to_string(),
                    mode == current,
                    Command::UpdateTrack { track: Track { talk: mode, ..track.clone() } },
                )
            })
            .collect();
        self.menu_row(
            72.,
            ("talk-mode", track.id.0.as_u128() as u64),
            "Mic",
            talk_label(current).to_string(),
            None,
            options,
            Some((
                "talk-info",
                "Push to talk: heard only while you hold its key. Push to mute: silent while you hold it. The key works in any app.",
            )),
            cx,
        )
    }

    /// A bus, a mix or the master.
    pub(super) fn strip_inspector(
        &self,
        workspace: &Workspace,
        strip: MixerStrip,
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match strip {
            MixerStrip::Bus(id) => {
                let Some(b) = workspace.audio.bus(id).cloned() else { return body.into_any_element() };
                let route = {
                    let b2 = b.clone();
                    self.route_choices(
                        workspace,
                        Some(id),
                        b.route,
                        move |r| Command::UpdateBus { bus: Bus { route: r, ..b2.clone() } },
                        cx,
                    )
                };
                let pan = {
                    let b2 = b.clone();
                    self.slider(
                        format!("pan:{id}"),
                        (-1.0, 1.0, 0.01),
                        b.pan,
                        move |v| Command::UpdateBus { bus: Bus { pan: v, ..b2.clone() } },
                        cx,
                    )
                };
                let sends = {
                    let b2 = b.clone();
                    self.sends_rows(
                        workspace,
                        id,
                        &b.sends,
                        move |s| Command::UpdateBus { bus: Bus { sends: s, ..b2.clone() } },
                        cx,
                    )
                };
                let raw = workspace.outputs.recording.raw;
                let rec = if raw { b.record_raw } else { b.record };
                let flip_rec = if raw {
                    Command::UpdateBus { bus: Bus { record_raw: !rec, ..b.clone() } }
                } else {
                    Command::UpdateBus { bus: Bus { record: !rec, ..b.clone() } }
                };
                body.child(header("group", b.name.clone(), "BUS"))
                    .child(
                        self.section("Mix", None, cx)
                            .child(labelled("Output", route))
                            .child(labelled("Pan", pan))
                            .child(
                                div()
                                    .pt_1()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tok::text_tertiary())
                                    .child("SENDS"),
                            )
                            .child(sends)
                            .child({
                                let me = cx.entity().downgrade();
                                recording_rows(
                                    "bus-rec",
                                    raw,
                                    rec,
                                    move |_, cx| {
                                        let cmd = flip_rec.clone();
                                        let _ = me.update(cx, |this, cx| this.exec(cmd, cx));
                                    },
                                    None,
                                )
                            }),
                    )
                    .child(self.strip_effects_section(strip, &b.effects, cx))
                    .child(
                        div().pt_2().child(Button::new("remove-bus").label("Remove bus").small().danger().on_click(
                            cx.listener(move |this, _, _, cx| this.exec(Command::RemoveBus { bus: id }, cx)),
                        )),
                    )
                    .into_any_element()
            }
            MixerStrip::Mix(id) => {
                let Some(m) = workspace.audio.mix(id).cloned() else { return body.into_any_element() };
                let fed = workspace.tracks.iter().filter(|t| t.sends.iter().any(|s| s.mix == id)).count()
                    + workspace.audio.buses.iter().filter(|b| b.sends.iter().any(|s| s.mix == id)).count();
                body.child(
                    header("split", m.name.clone(), "MIX").child(ui::info(
                        "mix-info",
                        format!(
                            "{fed} strip{} send{} to it. Use it for headphones, a Twitch VOD track, a mix-minus for a guest on a call app or a music-free stream (Lightair's own guests get theirs automatically).",
                            if fed == 1 { "" } else { "s" },
                            if fed == 1 { "s" } else { "" }
                        ),
                    )),
                )
                    .child({
                        let mm = m.clone();
                        let pan = self.slider(format!("mixpan:{id}"), (-1.0, 1.0, 0.01), m.pan, move |v| {
                            Command::UpdateMix { mix: AudioMix { pan: v, ..mm.clone() } }
                        }, cx);
                        labelled("Balance", pan)
                    })
                    .child({
                        let on = m.to_program;
                        let cmd = Command::UpdateMix { mix: AudioMix { to_program: !on, ..m.clone() } };
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .py_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().text_size(px(12.)).child("Into Program too"))
                                    .child(ui::info("mix-to-program-info", "An effects return (a shared reverb), heard on the stream")),
                            )
                            .child(
                                super::settings::switch("mix-to-program", on)
                                    .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                            )
                    })
                    .child({
                        // also on a device of its own (a second pair of headphones, a room speaker)
                        let devices = OUTPUT_DEVICES.get();
                        let mut chips = div().flex().flex_wrap().gap_1();
                        let mut options: Vec<(String, Option<String>)> = vec![("Nowhere else".into(), None)];
                        options.extend(devices.into_iter().map(|(name, dev)| (name, Some(dev))));
                        for (n, (name, dev)) in options.into_iter().enumerate() {
                            let on = m.device == dev;
                            let cmd = Command::UpdateMix { mix: AudioMix { device: dev, ..m.clone() } };
                            chips = chips.child(
                                div()
                                    .id(("mix-device", n))
                                    .px_2()
                                    .h(px(22.))
                                    .flex()
                                    .items_center()
                                    .min_w_0()
                                    .rounded(px(5.))
                                    .text_size(px(11.))
                                    .cursor_pointer()
                                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                                    .child(div().min_w_0().truncate().child(name))
                                    .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                            );
                        }
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .py_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(div().text_size(px(12.)).child("Also plays on"))
                                    .child(ui::info("mix-device-info", "This mix, as it sounds after its fader, on another output: a guest's headphones, a speaker in the room, an interface's outputs")),
                            )
                            .child(chips)
                    })
                    .child({
                        let raw = workspace.outputs.recording.raw;
                        let rec = if raw { m.record_raw } else { m.record };
                        let flip = if raw {
                            Command::UpdateMix { mix: AudioMix { record_raw: !rec, ..m.clone() } }
                        } else {
                            Command::UpdateMix { mix: AudioMix { record: !rec, ..m.clone() } }
                        };
                        let me = cx.entity().downgrade();
                        recording_rows(
                            "mix-rec",
                            raw,
                            rec,
                            move |_, cx| {
                                let cmd = flip.clone();
                                let _ = me.update(cx, |this, cx| this.exec(cmd, cx));
                            },
                            None,
                        )
                    })
                    .child(self.strip_effects_section(strip, &m.effects, cx))
                    .child(div().pt_2().child(
                        Button::new("remove-mix").label("Remove mix").small().danger().on_click(
                            cx.listener(move |this, _, _, cx| this.exec(Command::RemoveMix { mix: id }, cx)),
                        ),
                    ))
                    .into_any_element()
            }
            MixerStrip::Master => body
                .child(header("radio", "Master".into(), "MASTER").child(ui::info(
                    "master-info",
                    "What the stream and the recording's main track carry. A limiter here keeps it from clipping.",
                )))
                .child(self.strip_effects_section(strip, &workspace.audio.master.effects, cx))
                .into_any_element(),
            MixerStrip::Track(_) => body.into_any_element(),
        }
    }
}

/// New strips from the mixer's add menu.
pub fn new_bus(workspace: &Workspace) -> Bus {
    Bus::new(format!("Bus {}", workspace.audio.buses.len() + 1))
}

pub fn new_mix(workspace: &Workspace) -> AudioMix {
    AudioMix::new(format!("Mix {}", workspace.audio.mixes.len() + 1))
}
