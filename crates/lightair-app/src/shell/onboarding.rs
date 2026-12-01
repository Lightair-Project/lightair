//! First-run setup (docs/plans/onboarding.md): a sheet that asks what Lightair is for, shows
//! what this computer has, measures the upload if asked, and applies the settings that suit it.
//! Shown at the first launch; again from Settings › General, the palette and the Lightair menu.

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Command;

use super::StudioWindow;
use crate::setup::{self, Change, Facts, Motion, Purpose};
use crate::ui::{self, tok};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Welcome,
    Computer,
    Connection,
    Recommended,
}

pub(super) struct Onboarding {
    step: Step,
    purpose: Purpose,
    motion: Motion,
    /// What was found; `None` while still looking.
    facts: Option<Facts>,
    upload_kbps: Option<u32>,
    testing: bool,
    test_error: Option<String>,
    /// Recommendations unticked (by title).
    unticked: HashSet<&'static str>,
}

/// Whether the setup shows at launch: never finished or put off on this computer (or a newer
/// one came), and not started by automation.
pub(super) fn due(prefs: &crate::prefs::Preferences) -> bool {
    let automated = std::env::var_os("LIGHTAIR_OPEN").is_some()
        || std::env::var("LIGHTAIR_BACKGROUND").is_ok_and(|v| v == "1")
        || std::env::var("LIGHTAIR_STARTER").is_ok_and(|v| v == "plain")
        || std::env::var("LIGHTAIR_SETUP").is_ok_and(|v| v == "0");
    !automated && prefs.setup.version < setup::VERSION
}

impl StudioWindow {
    /// Opens the setup at its first step, with the last answers, and starts looking at the
    /// computer.
    pub(super) fn open_setup(&mut self, cx: &mut Context<Self>) {
        let remembered = self.prefs.setup;
        self.onboarding = Some(Onboarding {
            step: Step::Welcome,
            purpose: remembered.purpose,
            motion: remembered.motion,
            facts: None,
            upload_kbps: remembered.upload_kbps,
            testing: false,
            test_error: None,
            unticked: HashSet::new(),
        });
        let caps = self.studio.read(cx).engine().capabilities.encoders.clone();
        cx.spawn(async move |this, cx| {
            let facts = cx.background_executor().spawn(async move { setup::detect(&caps) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(o) = &mut this.onboarding {
                    // (the displays: on this thread, where macOS names them)
                    o.facts = Some(Facts { displays: setup::displays(), ..facts });
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Closes it; `finished`: it won't show at launch again (until a newer setup).
    fn close_setup(&mut self, finished: bool, cx: &mut Context<Self>) {
        if let Some(o) = self.onboarding.take()
            && finished
        {
            let remembered = setup::Remembered {
                version: setup::VERSION,
                purpose: o.purpose,
                motion: o.motion,
                upload_kbps: o.upload_kbps,
            };
            self.set_pref(|p| p.setup = remembered, cx);
        }
        cx.notify();
    }

    fn setup_step(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(o) = &mut self.onboarding {
            o.step = step;
        }
        cx.notify();
    }

    fn test_upload(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &mut self.onboarding else { return };
        if o.testing {
            return;
        }
        o.testing = true;
        o.test_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { setup::upload_kbps() }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(o) = &mut this.onboarding {
                    o.testing = false;
                    match result {
                        Ok(kbps) => o.upload_kbps = Some(kbps),
                        Err(e) => o.test_error = Some(e),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Development only (`shell/check_driver.rs`): steps the setup without clicking.
    pub(super) fn check_setup(&mut self, cmd: &str, rest: &str, cx: &mut Context<Self>) {
        match cmd {
            "setup" => {
                if self.onboarding.is_none() {
                    self.open_setup(cx);
                }
                let step = match rest {
                    "computer" => Step::Computer,
                    "connection" => Step::Connection,
                    "recommended" => Step::Recommended,
                    _ => Step::Welcome,
                };
                self.setup_step(step, cx);
            }
            "setup-answer" => {
                let mut words = rest.split_whitespace();
                if let Some(o) = &mut self.onboarding {
                    o.purpose = match words.next() {
                        Some("stream") => Purpose::Stream,
                        Some("record") => Purpose::Record,
                        _ => Purpose::Both,
                    };
                    o.motion = if words.next() == Some("talking") { Motion::Talking } else { Motion::Fast };
                }
                cx.notify();
            }
            "setup-upload" => self.test_upload(cx),
            "setup-apply" => self.apply_setup(cx),
            _ => {
                let o = self.onboarding.as_ref();
                tracing::info!(facts = ?o.and_then(|o| o.facts.as_ref()), upload = ?o.and_then(|o| o.upload_kbps), error = ?o.and_then(|o| o.test_error.as_ref()), "CHECK setup");
                for item in self.advice(cx).map(|a| a.items).unwrap_or_default() {
                    tracing::info!(title = item.title, now = %item.now, then = %item.then, same = item.same, why = %item.why, "CHECK setup item");
                }
            }
        }
    }

    fn advice(&self, cx: &App) -> Option<setup::Advice> {
        let o = self.onboarding.as_ref()?;
        let facts = o.facts.as_ref()?;
        let workspace = self.studio.read(cx).workspace();
        Some(setup::recommend(facts, o.purpose, o.motion, o.upload_kbps, workspace, &self.prefs))
    }

    /// Applies the ticked recommendations (the workspace's as one undo step), then closes.
    fn apply_setup(&mut self, cx: &mut Context<Self>) {
        let Some(advice) = self.advice(cx) else { return };
        let Some(o) = &self.onboarding else { return };
        let chosen: Vec<Change> =
            advice.items.into_iter().filter(|i| !i.same && !o.unticked.contains(i.title)).map(|i| i.change).collect();
        let workspace = self.studio.read(cx).workspace().clone();
        let commands = setup::commands(&workspace, &chosen.iter().collect::<Vec<_>>());
        if !commands.is_empty() {
            self.exec(Command::Batch { label: "Apply recommended settings".into(), commands }, cx);
        }
        for change in chosen {
            match change {
                Change::PreviewFps(rate) => self.set_preview_fps(rate, cx),
                Change::CameraHeight(height) => self.set_pref(|p| p.camera.height = height, cx),
                _ => {}
            }
        }
        self.close_setup(true, cx);
    }

    pub(super) fn onboarding_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let o = self.onboarding.as_ref()?;
        let streams = o.purpose.streams();
        let steps: Vec<Step> = [Step::Welcome, Step::Computer, Step::Connection, Step::Recommended]
            .into_iter()
            .filter(|s| streams || *s != Step::Connection)
            .collect();
        let at = steps.iter().position(|s| *s == o.step).unwrap_or(0);
        let next = steps.get(at + 1).copied();
        let back = at.checked_sub(1).and_then(|i| steps.get(i)).copied();

        let (title, body): (&str, AnyElement) = match o.step {
            Step::Welcome => ("Let's set Lightair up for this computer", self.setup_welcome(o, cx)),
            Step::Computer => ("This computer", self.setup_computer(o, cx)),
            Step::Connection => ("Your connection", self.setup_connection(o, cx)),
            Step::Recommended => ("Recommended settings", self.setup_recommended(o, cx)),
        };
        let busy = lightair_host::outputs::runtime().any_stream_running()
            || lightair_host::outputs::runtime().any_recording_running();
        let applying = o.step == Step::Recommended;
        let nothing_to_apply =
            applying && self.advice(cx).is_none_or(|a| a.items.iter().all(|i| i.same || o.unticked.contains(i.title)));

        let mut footer = div().flex().items_center().gap_2().child(
            div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!(
                "{} of {}",
                at + 1,
                steps.len()
            )),
        );
        footer = match back {
            Some(step) => footer.child(
                Button::new("setup-back")
                    .label("Back")
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.setup_step(step, cx))),
            ),
            None => footer.child(
                Button::new("setup-later")
                    .label("Not now")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_setup(true, cx))),
            ),
        };
        footer = match next {
            Some(step) => {
                let skip = o.step == Step::Connection && o.upload_kbps.is_none();
                footer.child(
                    Button::new("setup-next")
                        .label(if skip { "Skip" } else { "Continue" })
                        .small()
                        .when(skip, |b| b.outline())
                        .when(!skip, |b| b.primary())
                        .disabled(o.step == Step::Connection && o.testing)
                        .on_click(cx.listener(move |this, _, _, cx| this.setup_step(step, cx))),
                )
            }
            None if nothing_to_apply => footer.child(
                Button::new("setup-done")
                    .label("Done")
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.close_setup(true, cx))),
            ),
            None => footer.child(
                Button::new("setup-apply")
                    .label("Apply")
                    .small()
                    .primary()
                    .disabled(busy || o.facts.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.apply_setup(cx))),
            ),
        };

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse
                .occlude()
                .child(
                    div()
                        .id("setup")
                        .flex()
                        .flex_col()
                        .w(px(620.))
                        .h(px(600.))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_5()
                                .pt_5()
                                .pb_3()
                                .child(ui::icon("sparkles").size(px(16.)).text_color(tok::text_secondary()))
                                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title)),
                        )
                        .child(
                            div().id("setup-content").flex_1().min_h_0().overflow_y_scroll().px_5().pb_4().child(body),
                        )
                        .when(applying && busy, |d| {
                            d.child(
                                div()
                                    .px_5()
                                    .pb_2()
                                    .text_size(px(11.))
                                    .text_color(tok::warn())
                                    .child("Live or recording: apply these once it has stopped."),
                            )
                        })
                        .child(div().px_5().py_3().border_t_1().border_color(tok::border()).child(footer)),
                )
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------ steps

    fn setup_welcome(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let purposes = [
            (Purpose::Stream, "radio", "Stream", "Go live on Twitch, YouTube, Kick and more"),
            (Purpose::Record, "circle-dot", "Record", "Videos to edit or post later"),
            (Purpose::Both, "film", "Both", "Stream, and keep a recording"),
        ];
        let motions = [
            (Motion::Fast, "zap", "Games and fast motion", "60 frames a second where it fits"),
            (Motion::Talking, "camera", "Talking, camera, slides", "30 frames a second, every bit on detail"),
        ];
        let mut what = div().flex().gap_2();
        for (i, (p, icon, title, line)) in purposes.into_iter().enumerate() {
            what = what.child(choice_card(("setup-purpose", i), icon, title, line, o.purpose == p).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(o) = &mut this.onboarding {
                        o.purpose = p;
                    }
                    cx.notify();
                }),
            ));
        }
        let mut screen = div().flex().gap_2();
        for (i, (m, icon, title, line)) in motions.into_iter().enumerate() {
            screen = screen.child(choice_card(("setup-motion", i), icon, title, line, o.motion == m).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(o) = &mut this.onboarding {
                        o.motion = m;
                    }
                    cx.notify();
                }),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(div().text_color(tok::text_secondary()).child(
                "Lightair looks at this computer (and your upload, if you like) and recommends the canvas, bitrates and recording settings that suit it. You see everything before it changes.",
            ))
            .child(div().flex().flex_col().gap_2().child(section("What will you do?")).child(what))
            .child(div().flex().flex_col().gap_2().child(section("What's on screen most?")).child(screen))
            .into_any_element()
    }

    fn setup_computer(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = &o.facts else {
            return looking("Looking at this computer…");
        };
        let m = &f.machine;
        let processor = m.cpu_name.clone().unwrap_or_else(|| "Processor".into());
        let cores = if m.physical_cores == m.logical_cores {
            format!("{} cores", m.physical_cores)
        } else {
            format!("{} cores, {} threads", m.physical_cores, m.logical_cores)
        };
        let graphics = m.gpus.first().map_or_else(
            || "Not found".to_string(),
            |g| {
                let memory = if g.dedicated_memory > 0 {
                    format!(" · {:.0} GB", g.dedicated_memory as f64 / (1u64 << 30) as f64)
                } else {
                    " · shares the memory".into()
                };
                format!("{}{memory}", g.model)
            },
        );
        let mut encoders: Vec<String> = Vec::new();
        match f.encoders.h264 {
            Some(maker) => encoders.push(format!("H.264 on the {maker}")),
            None => encoders.push("No hardware encoder".into()),
        }
        if f.encoders.hevc {
            encoders.push("HEVC".into());
        }
        if f.encoders.prores {
            encoders.push("ProRes".into());
        }
        if f.encoders.x264 {
            encoders.push("x264 (processor)".into());
        }
        let tier = setup::tier(f);

        let mut found = div().flex().flex_col().gap_1();
        found = found
            .child(fact("zap", "Processor", vec![format!("{processor} · {cores}")]))
            .child(fact("hard-drive", "Memory", vec![format!("{:.0} GB", f.memory_gb())]))
            .child(fact("sparkles", "Graphics", vec![graphics]))
            .child(fact("film", "Video encoders", vec![encoders.join(" · ")]))
            .child(fact(
                "monitor",
                "Displays",
                if f.displays.is_empty() {
                    vec!["None found".into()]
                } else {
                    f.displays
                        .iter()
                        .map(|d| {
                            let hz = d.hz.map_or(String::new(), |hz| format!(" at {hz:.0} Hz"));
                            format!(
                                "{}: {}×{}{hz}{}",
                                d.name,
                                d.pixels.0,
                                d.pixels.1,
                                if d.main { " (main)" } else { "" }
                            )
                        })
                        .collect()
                },
            ))
            .child(fact(
                "camera",
                "Cameras",
                if f.cameras.is_empty() {
                    vec!["None connected".into()]
                } else {
                    f.cameras
                        .iter()
                        .map(|c| match c.best {
                            Some((w, h, fps)) => format!(
                                "{}: up to {w}×{h} at {fps:.0} fps{}",
                                c.name,
                                if c.virtual_camera { " (virtual)" } else { "" }
                            ),
                            None => c.name.clone(),
                        })
                        .collect()
                },
            ))
            .child(fact(
                "mic",
                "Microphones",
                if f.microphones.is_empty() { vec!["None found".into()] } else { f.microphones.clone() },
            ));

        let mut access = div().flex().flex_col().gap_1();
        for p in crate::permissions::all().into_iter().filter(|p| matches!(p.key, "camera" | "microphone" | "screen")) {
            let key = p.key;
            use crate::permissions::State;
            let (state, colour) = match p.state {
                State::Allowed => ("Allowed", tok::ok()),
                State::Denied => ("Not allowed", tok::warn()),
                _ => ("Not asked yet", tok::text_tertiary()),
            };
            let control = match p.state {
                State::Allowed => None,
                State::Denied => Some(
                    Button::new(SharedString::from(format!("setup-perm-{key}")))
                        .label("Open Settings")
                        .xsmall()
                        .outline()
                        .on_click(move |_, _, _| crate::permissions::open_settings(key))
                        .into_any_element(),
                ),
                _ => Some(
                    Button::new(SharedString::from(format!("setup-perm-{key}")))
                        .label("Allow")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(move |_, _, _, cx| {
                            crate::permissions::ask(key);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            };
            access = access.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(36.))
                    .px_3()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .child(div().flex_1().child(p.name))
                    .child(div().text_size(px(11.)).text_color(colour).child(state))
                    .children(control),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(tok::border())
                    .child(ui::icon("circle-check").size(px(15.)).text_color(if tier == setup::Tier::Light {
                        tok::warn()
                    } else {
                        tok::ok()
                    }))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(tier.label()))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(format!("{} {}", m.os_name, m.os_version)),
                    ),
            )
            .child(div().flex().flex_col().gap_2().child(section("Found")).child(found))
            .child(div().flex().flex_col().gap_2().child(section("Access")).child(access))
            .into_any_element()
    }

    fn setup_connection(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let workspace = self.studio.read(cx).workspace();
        let on = workspace.outputs.destinations.iter().filter(|d| d.enabled).count();
        let result: AnyElement = match (o.testing, o.upload_kbps, &o.test_error) {
            (true, ..) => looking("Testing… about eight seconds"),
            (false, _, Some(e)) => div().text_color(tok::warn()).child(e.clone()).into_any_element(),
            (false, Some(kbps), None) => {
                let budget = setup::budget_kbps(kbps, workspace);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(format!("{:.1} Mbps up", kbps as f64 / 1000.0)))
                    .child(div().text_color(tok::text_secondary()).child(format!(
                        "Streams may use up to {:.1} Mbps{}: three quarters of it, so the connection never runs full.",
                        budget as f64 / 1000.0,
                        if on > 1 { format!(" each ({on} outputs on)") } else { String::new() },
                    )))
                    .into_any_element()
            }
            _ => div()
                .text_color(tok::text_tertiary())
                .child("Not tested: Lightair uses bitrates every platform takes, which a slow connection may still struggle with.")
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().text_color(tok::text_secondary()).child(
                "How fast your connection sends decides how much detail a stream can carry. The test sends random data for about eight seconds to Cloudflare's speed test: nothing about you or this computer.",
            ))
            .child(
                div().flex().child(
                    Button::new("setup-test")
                        .label(if o.upload_kbps.is_some() || o.test_error.is_some() { "Test again" } else { "Test upload speed" })
                        .small()
                        .outline()
                        .disabled(o.testing)
                        .on_click(cx.listener(|this, _, _, cx| this.test_upload(cx))),
                ),
            )
            .child(div().p_4().rounded(px(10.)).bg(tok::bg_raised()).child(result))
            .into_any_element()
    }

    fn setup_recommended(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let Some(advice) = self.advice(cx) else {
            return looking("Looking at this computer…");
        };
        let mut list = div().flex().flex_col().gap_1p5();
        for (i, item) in advice.items.iter().enumerate() {
            let title = item.title;
            let ticked = !item.same && !o.unticked.contains(title);
            let tick: AnyElement = if item.same {
                ui::icon("check").size(px(14.)).text_color(tok::ok()).into_any_element()
            } else {
                div()
                    .size(px(14.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(if ticked { tok::accent_primary() } else { tok::border_strong() })
                    .when(ticked, |d| d.bg(tok::accent_primary()))
                    .into_any_element()
            };
            let change: AnyElement = if item.same {
                div()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child(format!("{} · already set", item.then))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(12.))
                    .child(div().text_color(tok::text_tertiary()).child(item.now.clone()))
                    .child(ui::icon("arrow-right").size(px(12.)).text_color(tok::text_tertiary()))
                    .child(div().text_color(tok::text()).child(item.then.clone()))
                    .into_any_element()
            };
            list = list.child(
                div()
                    .id(("setup-item", i))
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_3()
                    .py_2p5()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .when(!item.same, |d| {
                        d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(o) = &mut this.onboarding
                                && !o.unticked.remove(title)
                            {
                                o.unticked.insert(title);
                            }
                            cx.notify();
                        }))
                    })
                    .child(div().flex_none().mt(px(3.)).child(tick))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::MEDIUM).child(title))
                            .child(change)
                            .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(item.why.clone())),
                    ),
            );
        }
        let lines = |items: &[String], icon: &'static str, colour: Hsla| {
            let mut d = div().flex().flex_col().gap_1p5();
            for line in items {
                d = d.child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .text_size(px(12.))
                        .child(div().flex_none().mt(px(2.)).child(ui::icon(icon).size(px(13.)).text_color(colour)))
                        .child(div().flex_1().text_color(tok::text_secondary()).child(line.clone())),
                );
            }
            d
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when(!advice.warnings.is_empty(), |d| d.child(lines(&advice.warnings, "triangle-alert", tok::warn())))
            .child(list)
            .when(!advice.notes.is_empty(), |d| d.child(lines(&advice.notes, "info", tok::text_tertiary())))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(tok::text_tertiary())
                    .child("Applying is one step you can undo. Run this again any time from Settings › General."),
            )
            .into_any_element()
    }
}

fn section(title: &'static str) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tok::text_tertiary())
        .child(title.to_uppercase())
}

fn looking(text: &'static str) -> AnyElement {
    div().py_6().text_color(tok::text_tertiary()).child(text).into_any_element()
}

/// A choice in a row of cards: an icon, a title and a line under it.
fn choice_card(
    id: impl Into<ElementId>,
    icon: &str,
    title: &'static str,
    line: &'static str,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .flex_1()
        .min_w_0()
        .p_3()
        .rounded(px(10.))
        .cursor_pointer()
        .border_1()
        .border_color(if on { tok::accent_primary() } else { tok::border() })
        .when(on, |d| d.bg(tok::bg_selected()))
        .when(!on, |d| d.hover(|d| d.bg(tok::bg_raised())))
        .child(ui::icon(icon).size(px(16.)).text_color(if on { tok::text() } else { tok::text_secondary() }))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(line))
}

/// What was found of one kind: its icon and name, a line for each.
fn fact(icon: &str, name: &'static str, lines: Vec<String>) -> Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(tok::bg_raised())
        .child(div().flex_none().mt(px(2.)).child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary())))
        .child(div().w(px(110.)).flex_none().text_color(tok::text_secondary()).child(name))
        .child(div().flex().flex_col().gap_0p5().flex_1().min_w_0().children(lines.into_iter().map(|l| div().child(l))))
}
