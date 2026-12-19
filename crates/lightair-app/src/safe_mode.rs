//! Safe mode, the app's side (lightair-docs lightair/docs/plans/safe-mode.md): deciding it as
//! Lightair starts, the question after a crash, what's off, and restarting. The engine's side
//! (what doesn't load while it's on) is `lightair_host::safe_mode`.
//!
//! What counts as a plugin: VST3 and Audio Unit effects (and their editors), browser sources
//! (Chromium), and add-on packages that run code (helpers and scripts). Lightair's own effects,
//! avatars, captures, encoders, Syphon and Spout, and PiAir (Lightair's own, in a process of its
//! own) stay on.
//!
//! On when: `--safe-mode` or `LIGHTAIR_SAFE_MODE=1`; ⌥ (macOS) or Shift (Windows) held as
//! Lightair starts; or chosen in the question shown before the main window when the last launch
//! didn't end cleanly (crash.rs), whose primary button is Start without plugins after three
//! such launches in a row. It lasts until Lightair quits; nothing in the workspace changes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::native_crash::Suspect;
use crate::ui::{self, tok};

/// The question after a crash.
pub struct Offer {
    /// "Last time, at 21:47".
    when: String,
    suspect: Option<Suspect>,
    /// Start without plugins is the primary button (the third unclean end in a row).
    safe_first: bool,
}

/// Decides safe mode as Lightair starts (after `crash::start`): on at once when asked for (the
/// flag, the variable, the key held), else the question to ask when the last launch didn't end
/// cleanly. `background`: a copy a test started, which never reads the keyboard.
pub fn decide(background: bool) -> Option<Offer> {
    let asked =
        std::env::args().any(|a| a == "--safe-mode") || std::env::var("LIGHTAIR_SAFE_MODE").is_ok_and(|v| v == "1");
    if asked || (!background && key_held()) {
        lightair_host::safe_mode::turn_on();
        tracing::info!(how = if asked { "asked for" } else { "key held" }, "safe mode: plugins are off");
        return None;
    }
    // test hook: the question as after a crash ("1", or a crash log's suspect: "vst3 Acme Compressor")
    #[cfg(feature = "test-hooks")]
    if let Ok(v) = std::env::var("LIGHTAIR_SAFE_MODE_PROMPT") {
        return Some(Offer {
            when: when(Some(std::time::SystemTime::now())),
            suspect: Suspect::parse(&v),
            safe_first: false,
        });
    }
    let last = crate::crash::last_launch()?;
    Some(Offer { when: when(last.ended), suspect: last.suspect, safe_first: last.streak >= 3 })
}

/// Whether plugins are off.
pub fn on() -> bool {
    lightair_host::safe_mode::on()
}

/// "Last time, at 21:47" (a date when it wasn't today).
fn when(ended: Option<std::time::SystemTime>) -> String {
    let Some(t) = ended else { return "Last time".into() };
    let t = chrono::DateTime::<chrono::Local>::from(t);
    if t.date_naive() == chrono::Local::now().date_naive() {
        format!("Last time, at {}", t.format("%H:%M"))
    } else {
        format!("Last time, on {} at {}", t.format("%-d %B"), t.format("%H:%M"))
    }
}

/// ⌥ (macOS) or Shift (Windows) held now.
#[cfg(target_os = "macos")]
fn key_held() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }
    // kCGEventSourceStateHIDSystemState, kCGEventFlagMaskAlternate
    // SAFETY: reads the keyboard's modifier state; no arguments to keep alive
    unsafe { CGEventSourceFlagsState(1) & 0x0008_0000 != 0 }
}

#[cfg(windows)]
fn key_held() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SHIFT};
    // SAFETY: reads a key's state
    unsafe { GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000 != 0 }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn key_held() -> bool {
    false
}

/// What's off, for the title bar's popover: (VST3 and AU effects, browser sources, add-ons).
pub fn off_counts(workspace: &lightair_model::Workspace) -> (usize, usize, usize) {
    let effects = lightair_host::plugins::inserts(workspace).len();
    let browsers = workspace.sources.values().filter(|s| s.kind == lightair_host::web::KIND).count();
    let add_ons = crate::helpers_host::wanted_count() + crate::scripts_host::wanted_count();
    (effects, browsers, add_ons)
}

/// Starts Lightair again, with plugins off or on, once this copy has quit; then quits.
pub fn restart(safe: bool, cx: &mut App) {
    let pid = std::process::id().to_string();
    let Ok(exe) = std::env::current_exe() else { return };
    let mut args: Vec<String> = Vec::new();
    if safe {
        args.push("--safe-mode".into());
    }
    #[cfg(target_os = "macos")]
    let mut cmd = {
        // the app through Launch Services (as from Finder); a build outside an app, itself
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(std::path::Path::to_path_buf);
        let start = match &app {
            Some(_) => r#"/usr/bin/open -n -a "$LIGHTAIR_RESTART" --args "$@""#,
            None => r#""$LIGHTAIR_RESTART" "$@" >/dev/null 2>&1 &"#,
        };
        let script = format!("while kill -0 \"$LIGHTAIR_PID\" 2>/dev/null; do sleep 0.2; done; {start}");
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg(script).arg("sh").args(&args).env("LIGHTAIR_RESTART", app.as_deref().unwrap_or(&exe));
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let list = if args.is_empty() { String::new() } else { format!(" -ArgumentList '{}'", args.join("','")) };
        let script = format!(
            "while (Get-Process -Id $env:LIGHTAIR_PID -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }}\n\
             Start-Process -FilePath $env:LIGHTAIR_RESTART{list}"
        );
        let mut c = std::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
            .env("LIGHTAIR_RESTART", &exe);
        use std::os::windows::process::CommandExt as _;
        // CREATE_NO_WINDOW
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = std::process::Command::new(&exe);
    // the next copy decides for itself
    cmd.env("LIGHTAIR_PID", pid).env_remove("LIGHTAIR_SAFE_MODE").env_remove("LIGHTAIR_SAFE_MODE_PROMPT");
    match cmd.spawn() {
        Ok(_) => cx.quit(),
        Err(e) => tracing::warn!(%e, "couldn't restart Lightair"),
    }
}

// ------------------------------------------------------------------ the question after a crash

/// What opens the studio once the question is answered (taken once).
type Then = Rc<RefCell<Option<Box<dyn FnOnce(&mut App)>>>>;

/// The prompt's width, and its buttons' height.
const W: f32 = 480.;
const BUTTON_H: f32 = 40.;

/// Asks before the main window opens; `then` opens it once the question is answered (plugins
/// load only after that). Closing the question quits.
pub fn ask(offer: Offer, background: bool, cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let answered = Rc::new(Cell::new(false));
    let then: Then = Rc::new(RefCell::new(Some(Box::new(then))));
    // macOS: the title bar's buttons sit over the top of the card
    let top = if cfg!(target_os = "macos") { 28. } else { 0. };
    let height = top
        + 24.
        + 36.
        + 16.
        + if offer.suspect.is_some() { 34. + 16. } else { 0. }
        + BUTTON_H * 2.
        + 8.
        + 16.
        + 26.
        + 20.;
    let options = WindowOptions {
        focus: !background,
        is_resizable: false,
        is_minimizable: false,
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(W), px(height)), cx))),
        titlebar: Some(TitlebarOptions {
            title: Some("Lightair".into()),
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: Some(point(px(12.), px(12.))),
        }),
        ..Default::default()
    };
    let (done, next) = (answered.clone(), then.clone());
    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Prompt { offer, focus, top, answered: done, then: next }
        })
    });
    let Ok((prompt, _)) = opened else {
        // no window: start as usual
        if let Some(then) = then.borrow_mut().take() {
            then(cx);
        }
        return;
    };
    let id = prompt.window_id();
    cx.on_window_closed(move |cx, closed| {
        if closed == id && !answered.get() {
            // closed without an answer: Lightair doesn't start (and has nothing to say next time)
            crate::crash::quit_cleanly();
            cx.quit();
        }
    })
    .detach();
}

struct Prompt {
    offer: Offer,
    focus: FocusHandle,
    top: f32,
    answered: Rc<Cell<bool>>,
    then: Then,
}

impl Prompt {
    /// Starts Lightair, plugins off for `safe`: the main window first, then this one closes.
    fn start(&mut self, safe: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.answered.replace(true) {
            return;
        }
        if safe {
            lightair_host::safe_mode::turn_on();
            tracing::info!("safe mode: plugins are off (chosen after a crash)");
        }
        // answered here: the main window doesn't say it again
        crate::crash::dismiss();
        let then = self.then.borrow_mut().take();
        let me = window.window_handle();
        cx.defer(move |cx| {
            if let Some(then) = then {
                then(cx);
            }
            let _ = me.update(cx, |_, window, _| window.remove_window());
        });
    }
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let safe_first = self.offer.safe_first;
        let button = |id: &'static str, label: &'static str, primary: bool, info: Option<&'static str>| {
            div()
                .id(id)
                .h(px(BUTTON_H))
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .rounded(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .when(primary, |d| {
                    d.bg(tok::accent_primary()).text_color(tok::text_inverse()).hover(|d| d.opacity(0.9))
                })
                .when(!primary, |d| {
                    d.border_1()
                        .border_color(tok::border_strong())
                        .text_color(tok::text())
                        .hover(|d| d.bg(tok::bg_selected()))
                })
                .child(label)
                .when_some(info, |d, text| d.child(ui::info(SharedString::from(format!("{id}-info")), text)))
        };
        const WITHOUT: &str = "Starts with VST3 and AU effects, browser sources and other add-ons turned off, so a plugin that crashes cannot stop Lightair from opening. Your scenes and settings are kept; turn the plugins back on by restarting normally.";
        let normally = button("start-normally", "Start normally", !safe_first, None)
            .on_click(cx.listener(|this, _, window, cx| this.start(false, window, cx)));
        let without = button("start-without-plugins", "Start without plugins", safe_first, Some(WITHOUT))
            .on_click(cx.listener(|this, _, window, cx| this.start(true, window, cx)));
        let (first, second) = if safe_first { (without, normally) } else { (normally, without) };
        let suspect = self.offer.suspect.as_ref().map(|s| {
            let (name, kind) = s.shown();
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(10.))
                .h(px(34.))
                .rounded(px(6.))
                .bg(tok::bg_app())
                .text_size(px(12.))
                .text_color(tok::text_secondary())
                .child(ui::icon("puzzle").flex_none().size(px(14.)).text_color(tok::warn()))
                .child(div().flex_1().min_w_0().truncate().child(
                    StyledText::new(format!("The crash happened in {name} ({kind}).")).with_highlights([(
                        "The crash happened in ".len().."The crash happened in ".len() + name.len(),
                        HighlightStyle {
                            color: Some(tok::text()),
                            font_weight: Some(FontWeight::SEMIBOLD),
                            ..Default::default()
                        },
                    )]),
                ))
        });
        div()
            .id("safe-mode-prompt")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                // Return: the primary button
                if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                    this.start(safe_first, window, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .pt(px(self.top + 24.))
            .px_6()
            .pb(px(20.))
            .bg(tok::bg_header())
            .text_color(tok::text())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .size(px(36.))
                            .rounded(px(8.))
                            .bg(tok::bg_app())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(ui::icon("triangle-alert").size(px(20.)).text_color(tok::warn())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Lightair closed unexpectedly"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(tok::text_secondary())
                                    .child(self.offer.when.clone()),
                            ),
                    ),
            )
            .children(suspect)
            .child(div().flex().flex_col().gap_2().child(first).child(second))
            .child(
                div().flex().items_center().child(
                    div()
                        .id("prompt-show-log")
                        .h(px(26.))
                        .px_3()
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::text_secondary())
                        .hover(|d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .child("Show log")
                        .on_click(|_, _, _| crate::crash::reveal_note_log()),
                ),
            )
    }
}
