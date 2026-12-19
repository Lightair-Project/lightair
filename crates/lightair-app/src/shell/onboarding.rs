//! First-run setup (docs/plans/onboarding.md; design: Claude Design, "Lightair first-run
//! setup"): a sheet in three steps. Two questions; what this Mac has, its permissions and an
//! optional upload test; the settings that suit it, applied as one undo step. Shown at the first
//! launch; again from Settings › General, the palette and the Lightair menu.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Command;

use super::StudioWindow;
use crate::setup::{self, Change, Facts, Motion, Purpose};
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// The sheet's size: the same on every step, so it never jumps.
const WIDTH: f32 = 560.;
const HEIGHT: f32 = 436.;
/// About how long the upload test takes (its bar fills over this).
const TEST_TIME: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Questions,
    ThisMac,
    Recommended,
}

const STEPS: [Step; 3] = [Step::Questions, Step::ThisMac, Step::Recommended];

pub(super) struct Onboarding {
    step: Step,
    purpose: Purpose,
    motion: Motion,
    /// What was found; `None` while still looking.
    facts: Option<Facts>,
    upload_kbps: Option<u32>,
    /// When the upload test started, while it runs.
    testing: Option<Instant>,
    test_error: Option<String>,
    /// Recommendations switched off (by title).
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
            step: Step::Questions,
            purpose: remembered.purpose,
            motion: remembered.motion,
            facts: None,
            upload_kbps: remembered.upload_kbps,
            testing: None,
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
    pub(super) fn close_setup(&mut self, finished: bool, cx: &mut Context<Self>) {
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
        if o.testing.is_some() {
            return;
        }
        o.testing = Some(Instant::now());
        o.test_error = None;
        // the bar moves while it runs
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.onboarding.as_ref().is_some_and(|o| o.testing.is_some())
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async { setup::upload_kbps() }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(o) = &mut this.onboarding {
                    o.testing = None;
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
                    "computer" | "this-mac" => Step::ThisMac,
                    "recommended" => Step::Recommended,
                    _ => Step::Questions,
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
            // `setup-upload <kbps>` takes that as the measured upload, without testing
            "setup-upload" => match rest.trim().parse::<u32>() {
                Ok(kbps) => {
                    if let Some(o) = &mut self.onboarding {
                        o.upload_kbps = Some(kbps);
                    }
                    cx.notify();
                }
                Err(_) => self.test_upload(cx),
            },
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

    /// Applies the recommendations that are on (the workspace's as one undo step), then closes.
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
        let at = STEPS.iter().position(|s| *s == o.step).unwrap_or(0);
        let busy = lightair_host::outputs::runtime().any_stream_running()
            || lightair_host::outputs::runtime().any_recording_running();
        // (worked out only where it's shown)
        let advice = if o.step == Step::Recommended { self.advice(cx) } else { None };

        let body = match o.step {
            Step::Questions => self.setup_questions(o, cx),
            Step::ThisMac => self.setup_this_mac(o, cx),
            Step::Recommended => self.setup_recommended(o, advice.as_ref(), busy, cx),
        };

        let body = div().child(body);

        // footer: where you are, then Back (or Not now) and the one primary action
        let mut dots = div().flex().items_center().gap(px(6.)).flex_1();
        for i in 0..STEPS.len() {
            dots = dots.child(div().h(px(4.)).w(px(if i == at { 16. } else { 4. })).rounded(px(2.)).bg(if i == at {
                tok::text()
            } else {
                tok::border_strong()
            }));
        }
        let back = at.checked_sub(1).map(|i| STEPS[i]);
        let secondary = match back {
            Some(step) => Button::new("setup-back")
                .label("Back")
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| this.setup_step(step, cx))),
            None => Button::new("setup-later")
                .label("Not now")
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| this.close_setup(true, cx))),
        };
        let primary =
            match STEPS.get(at + 1).copied() {
                Some(step) => Button::new("setup-next")
                    .label("Continue")
                    .primary()
                    .on_click(cx.listener(move |this, _, _, cx| this.setup_step(step, cx))),
                None => {
                    let changes = advice
                        .as_ref()
                        .map_or(0, |a| a.items.iter().filter(|i| !i.same && !o.unticked.contains(i.title)).count());
                    let label = match changes {
                        0 => "Done".to_string(),
                        1 => "Apply 1 change".to_string(),
                        n => format!("Apply {n} changes"),
                    };
                    Button::new("setup-apply")
                        .label(label)
                        .primary()
                        .disabled(advice.is_none() || (busy && changes > 0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if changes == 0 { this.close_setup(true, cx) } else { this.apply_setup(cx) }
                        }))
                }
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
                        .w(px(WIDTH))
                        .h(px(HEIGHT))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .bg(tok::bg_raised())
                        .border_1()
                        .border_color(tok::border())
                        .shadow_lg()
                        .child(div().id("setup-body").flex_1().min_h_0().scroll_y("setup-body").px_6().pt_6().child(body))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_6()
                                .py(px(14.))
                                .border_t_1()
                                .border_color(tok::border())
                                .child(dots)
                                .child(secondary)
                                .child(primary),
                        ),
                )
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------ steps

    fn setup_questions(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let mut purposes = div().flex().gap_2();
        for (i, (p, icon, label)) in [
            (Purpose::Stream, "radio", "Stream"),
            (Purpose::Record, "circle-dot", "Record"),
            (Purpose::Both, "layers", "Both"),
        ]
        .into_iter()
        .enumerate()
        {
            purposes = purposes.child(tile(("setup-purpose", i), icon, label, None, o.purpose == p).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(o) = &mut this.onboarding {
                        o.purpose = p;
                    }
                    cx.notify();
                }),
            ));
        }
        let mut motions = div().flex().gap_2();
        for (i, (m, icon, label, rate)) in [
            (Motion::Fast, "zap", "Games, fast motion", "60 fps"),
            (Motion::Talking, "message-square", "Talking, slides", "30 fps"),
        ]
        .into_iter()
        .enumerate()
        {
            motions = motions.child(tile(("setup-motion", i), icon, label, Some(rate), o.motion == m).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(o) = &mut this.onboarding {
                        o.motion = m;
                    }
                    cx.notify();
                }),
            ));
        }
        let mark = crate::starter::brand_icon();
        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(div().flex().flex_col().gap(px(14.)).child(img(mark).size(px(44.)).rounded(px(10.))).child(title(
                if cfg!(windows) { "Set up Lightair for this PC" } else { "Set up Lightair for this Mac" },
                20.,
            )))
            .child(question("What will you do?", purposes))
            .child(question("What's on screen most?", motions))
            .into_any_element()
    }

    fn setup_this_mac(&self, o: &Onboarding, cx: &mut Context<Self>) -> AnyElement {
        let Some(f) = &o.facts else {
            return div()
                .flex()
                .flex_col()
                .gap_4()
                .child(title("This Mac", 17.))
                .child(quiet("Looking…"))
                .into_any_element();
        };
        let m = &f.machine;
        let tier = setup::tier(f);
        let (tier_colour, tier_bg) = match tier {
            setup::Tier::Light => (tok::warn(), tok::warn().opacity(0.12)),
            _ => (tok::ok(), tok::ok().opacity(0.12)),
        };
        let processor = m.cpu_name.clone().unwrap_or_else(|| "Processor".into());
        let spec = format!(
            "{} cores · {:.0} GB · {} {}",
            m.physical_cores,
            f.memory_gb(),
            m.os_name,
            short_version(&m.os_version)
        );
        let hero = div()
            .flex()
            .items_center()
            .gap_3()
            .p(px(14.))
            .rounded(px(10.))
            .bg(tok::bg_panel())
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .bg(tok::bg_selected())
                    .child(ui::icon("cpu").size(px(18.)).text_color(tok::text())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).truncate().child(processor))
                    .child(caption(spec)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(tier_bg)
                    .text_color(tier_colour)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().size(px(6.)).rounded_full().bg(tier_colour))
                    .child(tier.label()),
            );

        // encoders: the hardware ones as chips, whose maker on the right
        let mut chips = div().flex().gap_1().flex_1();
        let mut names: Vec<&str> = Vec::new();
        if f.encoders.h264.is_some() {
            names.push("H.264");
        }
        if f.encoders.hevc {
            names.push("HEVC");
        }
        if f.encoders.prores {
            names.push("ProRes");
        }
        if names.is_empty() && f.encoders.x264 {
            names.push("Software H.264");
        }
        for n in names {
            chips = chips.child(
                div()
                    .h(px(20.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong())
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(n),
            );
        }
        let maker = f.encoders.h264.map_or("Processor", |m| m.strip_prefix("Apple ").map_or(m, capitalise));

        let main = f.displays.iter().find(|d| d.main).or(f.displays.first());
        let display = main.map_or_else(
            || (quiet("None found").into_any_element(), None),
            |d| {
                let hz = d.hz.map_or(String::new(), |hz| format!(" · {hz:.0} Hz"));
                (value_with_more(&d.name, f.displays.len() - 1), Some(format!("{}×{}{hz}", d.pixels.0, d.pixels.1)))
            },
        );
        let real: Vec<&setup::CameraFact> = f.cameras.iter().filter(|c| !c.virtual_camera && !c.desk_view).collect();
        let best = real.iter().max_by_key(|c| c.best.map_or(0, |b| b.0 * b.1));
        let camera = best.map_or_else(
            || (quiet("None connected").into_any_element(), None),
            |c| (value_with_more(&c.name, real.len() - 1), c.best.map(|(_, h, fps)| format!("{h}p{fps:.0}"))),
        );
        let mic = f.microphones.first().map_or_else(
            || (quiet("None found").into_any_element(), None),
            |(name, rate)| (value_with_more(name, f.microphones.len() - 1), Some(format!("{} kHz", rate / 1000))),
        );

        // access: allowed ones quiet, the rest a warning-coloured pill that asks
        let mut access = div().flex().items_center().gap(px(6.)).flex_1().min_w_0();
        for p in crate::permissions::all().into_iter().filter(|p| matches!(p.key, "camera" | "microphone" | "screen")) {
            use crate::permissions::State;
            let key = p.key;
            let pill = div()
                .id(SharedString::from(format!("setup-access-{key}")))
                .flex()
                .items_center()
                .gap_1()
                .h(px(24.))
                .px_2()
                .rounded(px(6.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM);
            access = access.child(match p.state {
                State::Allowed => pill
                    .bg(tok::bg_panel())
                    .text_color(tok::text_secondary())
                    .child(ui::icon("check").size(px(12.)).text_color(tok::ok()))
                    .child(p.name),
                state => pill
                    .cursor_pointer()
                    .border_1()
                    .border_color(tok::warn().opacity(0.45))
                    .bg(tok::warn().opacity(0.08))
                    .text_color(tok::warn())
                    .hover(|d| d.bg(tok::warn().opacity(0.16)))
                    .child(ui::icon("plus").size(px(12.)))
                    .child(p.name)
                    .tooltip(ui::tip(if state == State::Denied {
                        format!("Opens System Settings, where {} can be allowed for Lightair.", p.name.to_lowercase())
                    } else {
                        format!("Asks macOS to allow {}.", p.name.to_lowercase())
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if state == State::Denied {
                            crate::permissions::open_settings(key);
                        } else {
                            crate::permissions::ask(key);
                        }
                        cx.notify();
                    })),
            });
        }

        // the upload: a button, a bar while it runs, then what it measured
        let upload: AnyElement = match (o.testing, o.upload_kbps, &o.test_error) {
            (Some(started), ..) => {
                let done = (started.elapsed().as_secs_f32() / TEST_TIME.as_secs_f32()).min(0.95);
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .flex_1()
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(tok::border_strong())
                            .child(div().h_full().w(relative(done)).rounded(px(2.)).bg(tok::text())),
                    )
                    .child(caption("Testing"))
                    .into_any_element()
            }
            (None, _, Some(e)) => {
                div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::warn()).child(e.clone()).into_any_element()
            }
            (None, Some(kbps), None) => {
                div().flex_1().child(mono(format!("{:.1} Mbps", kbps as f64 / 1000.0), tok::text())).into_any_element()
            }
            _ => div().flex_1().child(quiet("Not tested")).into_any_element(),
        };
        let test_button = o.testing.is_none().then(|| {
            Button::new("setup-test")
                .label(if o.upload_kbps.is_some() || o.test_error.is_some() { "Test again" } else { "Test upload" })
                .xsmall()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.test_upload(cx)))
        });

        let table = div()
            .flex()
            .flex_col()
            .child(row(
                "Encoders",
                None,
                chips.into_any_element(),
                Some(caption(maker.to_string()).into_any_element()),
                true,
            ))
            .child(row("Display", None, display.0, display.1.map(|t| mono(t, tok::text_secondary()).into_any_element()), true))
            .child(row("Camera", None, camera.0, camera.1.map(|t| mono(t, tok::text_secondary()).into_any_element()), true))
            .child(row("Microphone", None, mic.0, mic.1.map(|t| mono(t, tok::text_secondary()).into_any_element()), true))
            .child(row("Access", None, access.into_any_element(), None, true))
            .child(row(
                "Upload",
                Some(if cfg!(windows) {
                    "Sends random data to Cloudflare's speed test for about eight seconds. Nothing about you or this PC is sent. Streams use three quarters of what it measures."
                } else {
                    "Sends random data to Cloudflare's speed test for about eight seconds. Nothing about you or this Mac is sent. Streams use three quarters of what it measures."
                }),
                upload,
                test_button.map(|b| b.into_any_element()),
                false,
            ));

        div().flex().flex_col().gap_4().child(title("This Mac", 17.)).child(hero).child(table).into_any_element()
    }

    fn setup_recommended(
        &self,
        o: &Onboarding,
        advice: Option<&setup::Advice>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let heading = |notes: Option<String>| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(title(if cfg!(windows) { "Recommended for this PC" } else { "Recommended for this Mac" }, 17.))
                .children(notes.map(|n| ui::info("setup-notes", n)))
        };
        let Some(advice) = advice else {
            return div().flex().flex_col().gap_4().child(heading(None)).child(quiet("Looking…")).into_any_element();
        };
        let notes = (!advice.notes.is_empty()).then(|| advice.notes.join("\n\n"));

        let mut warnings = div().flex().flex_col().gap_1p5();
        let mut lines: Vec<String> = advice.warnings.clone();
        if busy {
            lines.insert(0, "Live or recording: apply these once it stops.".into());
        }
        for line in &lines {
            warnings = warnings.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(tok::warn())
                    .child(div().flex_none().mt(px(2.)).child(ui::icon("triangle-alert").size(px(13.))))
                    .child(div().flex_1().min_w_0().child(line.clone())),
            );
        }

        let mut changes = div().flex().flex_col().gap(px(6.));
        for (i, item) in advice.items.iter().filter(|i| !i.same).enumerate() {
            let label = item.title;
            let on = !o.unticked.contains(label);
            changes = changes.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_h(px(52.))
                    .px(px(14.))
                    .rounded(px(10.))
                    .bg(tok::bg_panel())
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(div().min_w_0().child(label))
                            .child(ui::info(("setup-why", i), item.why.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w_0()
                            .child(mono(item.now.clone(), tok::text_tertiary()))
                            .child(ui::icon("arrow-right").size(px(12.)).text_color(tok::text_tertiary()))
                            .child(mono(item.then.clone(), if on { tok::text() } else { tok::text_tertiary() })),
                    )
                    .child(super::settings::switch(("setup-switch", i), on).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(o) = &mut this.onboarding
                                && !o.unticked.remove(label)
                            {
                                o.unticked.insert(label);
                            }
                            cx.notify();
                        },
                    ))),
            );
        }

        let right: Vec<String> = advice
            .items
            .iter()
            .filter(|i| i.same)
            .map(|i| match i.change {
                Change::Canvas(s) => format!("canvas {}", s.label()),
                _ => i.title.to_lowercase(),
            })
            .collect();
        let already = (!right.is_empty()).then(|| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .px_0p5()
                .text_size(px(13.))
                .text_color(tok::text_secondary())
                .child(div().flex_none().mt(px(2.)).child(ui::icon("check").size(px(14.)).text_color(tok::ok())))
                .child(div().flex_1().min_w_0().child(format!("Already right: {}", right.join(", "))))
        });
        let nothing = advice.items.iter().all(|i| i.same);

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(heading(notes))
            .when(!lines.is_empty(), |d| d.child(warnings))
            .when(!nothing, |d| d.child(changes))
            .children(already)
            .into_any_element()
    }
}

// ------------------------------------------------------------ pieces

fn title(text: &'static str, size: f32) -> Div {
    div().text_size(px(size)).line_height(px(size + 6.)).font_weight(FontWeight::SEMIBOLD).child(text)
}

fn caption(text: impl Into<SharedString>) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(tok::text_secondary()).child(text.into())
}

fn quiet(text: &'static str) -> Div {
    div().text_size(px(13.)).text_color(tok::text_tertiary()).child(text)
}

fn mono(text: impl Into<SharedString>, colour: Hsla) -> Div {
    div().flex_none().font_family(ui::MONO).text_size(px(12.)).text_color(colour).child(text.into())
}

/// A name, with "+N" for the others like it.
fn value_with_more(name: &str, others: usize) -> AnyElement {
    div()
        .flex()
        .gap_1()
        .min_w_0()
        .text_size(px(13.))
        .child(div().min_w_0().truncate().child(name.to_string()))
        .when(others > 0, |d| d.child(div().flex_none().text_color(tok::text_tertiary()).child(format!("+{others}"))))
        .into_any_element()
}

/// "macOS 27.2": the version without its patch number.
fn short_version(v: &str) -> String {
    v.split('.').take(2).collect::<Vec<_>>().join(".")
}

fn capitalise(s: &str) -> &'static str {
    // the makers' names, as they read on their own
    match s {
        "media engine" => "Media engine",
        _ => "Hardware",
    }
}

/// A question and its row of choices.
fn question(text: &'static str, choices: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(tok::text_secondary()).child(text))
        .child(choices)
}

/// A choice: an icon, its label, and a value on the right (the frame rate).
fn tile(
    id: impl Into<ElementId>,
    icon: &str,
    label: &'static str,
    value: Option<&'static str>,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .flex_1()
        .min_w_0()
        .h(px(48.))
        .px(px(14.))
        .rounded(px(10.))
        .cursor_pointer()
        .border_1()
        .border_color(if on { tok::text() } else { tok::border() })
        .bg(if on { tok::bg_selected() } else { tok::bg_panel() })
        .text_color(if on { tok::text() } else { tok::text_secondary() })
        .when(!on, |d| d.hover(|d| d.bg(tok::bg_header())))
        .child(ui::icon(icon).size(px(17.)))
        .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(label))
        .children(value.map(|v| mono(v, tok::text_tertiary())))
}

/// A row of the table: its name (with an ⓘ when it needs one), its value, and what's on the
/// right.
fn row(name: &'static str, tip: Option<&'static str>, value: AnyElement, right: Option<AnyElement>, rule: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(36.))
        .when(rule, |d| d.border_b_1().border_color(tok::border()))
        .child(
            div()
                .w(px(104.))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(13.))
                .text_color(tok::text_secondary())
                .child(name)
                .children(tip.map(|t| ui::info(SharedString::from(format!("setup-tip-{name}")), t))),
        )
        .child(div().flex().items_center().flex_1().min_w_0().child(value))
        .children(right)
}
