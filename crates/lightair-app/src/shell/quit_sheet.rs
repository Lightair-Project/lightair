//! Quitting while live or recording (docs/plans/quit-while-live.md): ⌘Q, the Quit menu and the
//! icon's menu ask first (the sheet); a quit Apple Event is refused with a banner, or stops
//! everything and quits (`quit saving no`); the system shutting down finishes the recording and
//! quits. The window's close button only hides it (`quick::home`). A quick recording counts too.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::outputs::{OutputKey, OutputState, runtime};

use super::StudioWindow;
use crate::ui::{self, tok};

/// Set once the quit has been agreed (the sheet, a forced stop): the system's own "may the app
/// terminate?" question then answers yes.
static APPROVED: AtomicBool = AtomicBool::new(false);
static TO_UI: OnceLock<UnboundedSender<Msg>> = OnceLock::new();

const QUIT_ANYWAY_AFTER: Duration = Duration::from_secs(10);
const BANNER_FOR: Duration = Duration::from_secs(300);

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Msg {
    /// A script's plain quit was refused.
    Refused,
    /// A quit that came from the system with nobody to answer (the Dock): ask with the sheet.
    Ask,
    /// What ran was stopped and is only being finished: it quits once that's done, nothing to ask.
    Finishing,
}

struct QuitTarget(WeakEntity<StudioWindow>);
impl Global for QuitTarget {}

/// Whether a stream or a recording runs (a quick recording too).
pub fn busy() -> bool {
    let rt = runtime();
    rt.any_stream_running() || rt.any_recording_running() || crate::quick::busy()
}

/// Quits for good (the question has been answered).
pub fn finish_quit(cx: &mut App) {
    APPROVED.store(true, Ordering::SeqCst);
    cx.quit();
}

/// Every hand-made quit (⌘Q, the menus, the icon's) goes through here.
pub fn request_quit(cx: &mut App) {
    if !busy() {
        return finish_quit(cx);
    }
    let Some(target) = cx.try_global::<QuitTarget>() else { return finish_quit(cx) };
    let weak = target.0.clone();
    // (stopped a moment ago, its files being finished: nothing to ask)
    let finishing = runtime().only_finishing() && !crate::quick::busy();
    let _ = weak.update(cx, |w, cx| if finishing { w.stop_and_quit(cx) } else { w.open_quit_sheet(cx) });
    // (the sheet is in the window, which may be hidden)
    crate::quick::home::show(cx);
}

/// Called once with the main window: the sheet's home, the close button's veto and the
/// messages from the system's quit question.
pub fn start(view: &Entity<StudioWindow>, cx: &mut App) {
    cx.set_global(QuitTarget(view.downgrade()));
    let (tx, mut rx) = unbounded();
    let _ = TO_UI.set(tx);
    let weak = view.downgrade();
    cx.spawn(async move |cx| {
        while let Some(msg) = rx.next().await {
            let weak = weak.clone();
            cx.update(|cx| {
                let _ = weak.update(cx, |w, cx| match msg {
                    Msg::Refused => w.show_quit_banner(cx),
                    Msg::Finishing => w.stop_and_quit(cx),
                    Msg::Ask => {
                        w.open_quit_sheet(cx);
                        cx.defer(crate::quick::home::show);
                    }
                });
            });
        }
    })
    .detach();
    #[cfg(target_os = "macos")]
    mac::install();
}

/// The close button, ⌘W and Alt+F4: whether the window really closes. It hides instead, and what
/// runs goes on (but once a quit is agreed it goes).
pub fn allow_close(cx: &mut App) -> bool {
    APPROVED.load(Ordering::SeqCst) || !crate::quick::home::close(cx)
}

/// Asks every stream and recording to stop (the same calls the Stop buttons end in).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn stop_all_now() {
    lightair_host::own_outputs::stop_all_streams();
    lightair_host::own_outputs::stop_recordings();
    crate::quick::stop_now();
}

/// Stops everything and waits (at most `limit`) for it to end: for the system's shutdown and
/// `quit saving no`, where nobody is there to watch.
#[cfg(target_os = "macos")]
fn stop_and_wait(limit: Duration) {
    stop_all_now();
    let start = Instant::now();
    while busy() && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(50));
    }
    crate::quick::settle();
}

fn marker() -> std::path::PathBuf {
    lightair_platform::paths::data_dir().join("quit-saved-on-shutdown")
}

/// The toast for the launch after the Mac shut down with something running.
pub fn shutdown_note() -> Option<&'static str> {
    std::fs::remove_file(marker()).ok().map(|_| "Your recording was saved when the Mac shut down.")
}

struct Row {
    /// `None`: a quick recording.
    key: Option<OutputKey>,
    name: String,
    stream: bool,
}

pub(super) struct QuitSheet {
    rows: Vec<Row>,
    stopping_since: Option<Instant>,
}

fn hms(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{} MB", bytes >> 20)
    }
}

impl StudioWindow {
    fn running_rows(&self, cx: &App) -> Vec<Row> {
        let ws = self.studio.read(cx).workspace().clone();
        let mut rows = Vec::new();
        for (id, status) in runtime().streams() {
            if status.state.is_running() {
                let name =
                    ws.outputs.destinations.iter().find(|d| d.id == id).map_or("Stream".into(), |d| d.name.clone());
                rows.push(Row { key: Some(OutputKey::Stream(id)), name, stream: true });
            }
        }
        let rec = runtime().recording();
        if rec.state.is_running() {
            let file = rec.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            let canvas = ws.primary_canvas().id;
            rows.push(Row {
                key: Some(OutputKey::Recording(canvas)),
                name: format!("Recording · {}", file.unwrap_or_default()),
                stream: false,
            });
        }
        if crate::quick::busy() {
            rows.push(Row { key: None, name: "Quick recording".into(), stream: false });
        }
        rows
    }

    pub(super) fn open_quit_sheet(&mut self, cx: &mut Context<Self>) {
        if self.quit_sheet.is_some() {
            return;
        }
        let rows = self.running_rows(cx);
        self.quit_banner = None;
        self.quit_sheet = Some(QuitSheet { rows, stopping_since: None });
        self.quit_tick(cx);
        cx.notify();
    }

    pub(super) fn show_quit_banner(&mut self, cx: &mut Context<Self>) {
        if self.quit_banner.is_none() && self.quit_sheet.is_none() {
            self.quit_banner = Some(Instant::now());
            self.quit_tick(cx);
            cx.notify();
        }
    }

    /// The sheet's two buttons, for the check driver.
    pub(super) fn quit_sheet_answer(&mut self, stop: bool, cx: &mut Context<Self>) {
        if stop {
            self.stop_and_quit(cx);
        } else {
            self.quit_sheet = None;
            cx.notify();
        }
    }

    /// Stop and quit: every output stops, the recording's file is finished, then Lightair quits.
    fn stop_and_quit(&mut self, cx: &mut Context<Self>) {
        if self.quit_sheet.is_none() {
            let rows = self.running_rows(cx);
            self.quit_sheet = Some(QuitSheet { rows, stopping_since: None });
        }
        self.quit_banner = None;
        if let Some(s) = &mut self.quit_sheet {
            s.stopping_since = Some(Instant::now());
        }
        self.studio.update(cx, |s, cx| {
            if runtime().any_stream_running() {
                s.end_stream(cx);
            }
            if runtime().any_recording_running() && !runtime().only_finishing() {
                s.toggle_recording(cx);
            }
        });
        crate::quick::stop_now();
        self.quit_tick(cx);
        cx.notify();
    }

    /// While the sheet or banner is up: redraws each second (the times tick), quits when the last
    /// output has ended after Stop and quit, and drops the banner when it's moot.
    fn quit_tick(&mut self, cx: &mut Context<Self>) {
        if self.quit_ticking {
            return;
        }
        self.quit_ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let go = this
                    .update(cx, |w, cx| {
                        if w.quit_sheet.is_none() && w.quit_banner.is_none() {
                            w.quit_ticking = false;
                            return false;
                        }
                        let idle = !busy();
                        if w.quit_sheet.is_some() && idle {
                            // it ended by itself (or by Stop and quit): quit as asked
                            w.quit_sheet = None;
                            w.quit_ticking = false;
                            finish_quit(cx);
                            return false;
                        }
                        if w.quit_banner.is_some_and(|t| idle || t.elapsed() > BANNER_FOR) {
                            w.quit_banner = None;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !go {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn quit_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.quit_sheet.as_ref()?;
        let stopping = sheet.stopping_since;
        let streams = sheet.rows.iter().filter(|r| r.stream).count();
        let recording = sheet.rows.iter().any(|r| !r.stream);
        let title = if stopping.is_some() {
            "Stopping…"
        } else {
            match (streams > 0, recording) {
                (true, true) => "Lightair is live and recording",
                (true, false) => "Lightair is live",
                _ => "Lightair is recording",
            }
        };
        let line = match (streams, recording) {
            (1, false) => "Quitting now ends your stream.".to_string(),
            (n, false) => format!("Quitting now ends {n} streams."),
            (0, true) => "Quitting now stops the recording and saves the file.".to_string(),
            (1, true) => "Quitting now ends your stream and stops the recording.".to_string(),
            (n, true) => format!("Quitting now ends {n} streams and stops the recording."),
        };
        let mut list = div().flex().flex_col().gap_1p5();
        for (i, row) in sheet.rows.iter().take(4).enumerate() {
            let status = row.key.map(|k| runtime().get(k)).unwrap_or_default();
            let running = if row.key.is_some() { status.state.is_running() } else { crate::quick::busy() };
            let ended = stopping.is_some() && !running;
            let ending = stopping.is_some() && running;
            let colour = if row.stream { tok::live() } else { tok::warn() };
            let right = if ended {
                "Ended".to_string()
            } else if ending && !row.stream {
                "Finishing the file…".to_string()
            } else if ending {
                "Ending…".to_string()
            } else if let OutputState::Active { since } | OutputState::Reconnecting { since } = status.state {
                let t = hms(since.elapsed());
                if row.stream || status.bytes == 0 { t } else { format!("{}  {t}", size(status.bytes)) }
            } else {
                String::new()
            };
            list = list.child(
                div()
                    .id(("quit-row", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .child(if ended {
                        ui::icon("circle-check").size(px(13.)).text_color(tok::ok()).into_any_element()
                    } else {
                        div().size(px(8.)).rounded_full().bg(colour).into_any_element()
                    })
                    .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
                    .child(div().flex_none().text_size(px(11.)).text_color(tok::text_tertiary()).child(right)),
            );
        }
        if sheet.rows.len() > 4 {
            list = list.child(
                div()
                    .text_size(px(11.))
                    .text_color(tok::text_tertiary())
                    .child(format!("and {} more", sheet.rows.len() - 4)),
            );
        }
        let quit_anyway = stopping.is_some_and(|t| t.elapsed() >= QUIT_ANYWAY_AFTER);
        let keep = cx.listener(|this, _, _, cx| {
            this.quit_sheet = None;
            cx.notify();
        });
        let keep_outside = cx.listener(|this, _, _, cx| {
            if this.quit_sheet.as_ref().is_some_and(|s| s.stopping_since.is_none()) {
                this.quit_sheet = None;
                cx.notify();
            }
        });
        let buttons = div()
            .flex()
            .justify_end()
            .items_center()
            .gap_2()
            .when(quit_anyway, |d| {
                d.child(
                    Button::new("quit-anyway")
                        .label("Quit anyway")
                        .small()
                        .ghost()
                        .on_click(cx.listener(|_, _, _, cx| finish_quit(cx))),
                )
            })
            .child(if stopping.is_some() {
                Button::new("quit-stopping").label("Stopping…").small().disabled(true).into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("quit-stop")
                                    .label("Stop and quit")
                                    .small()
                                    .outline()
                                    .text_color(tok::error())
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_and_quit(cx))),
                            )
                            .child(ui::info(
                                "quit-stop-tip",
                                "Ends every stream and finishes the recording file first, so it plays. Takes a few seconds.",
                            )),
                    )
                    .child(Button::new("quit-keep").label("Keep going").small().primary().on_click(keep))
                    .into_any_element()
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(tok::scrim())
                .occlude()
                .on_mouse_down(MouseButton::Left, keep_outside)
                .child(
                    div()
                        .id("quit-sheet")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w(px(420.))
                        .p_5()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .when(stopping.is_none(), |d| d.child(div().text_color(tok::text_secondary()).child(line)))
                        .child(list)
                        .child(buttons),
                )
                .into_any_element(),
        )
    }

    /// Under the title bar, after a script's quit was refused while live.
    pub(super) fn quit_banner_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.quit_banner?;
        Some(
            div()
                .absolute()
                .top(px(44.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("quit-banner")
                        .flex()
                        .items_center()
                        .gap_3()
                        .h(px(40.))
                        .px_3()
                        .rounded(px(10.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(div().size(px(8.)).rounded_full().bg(tok::live()))
                        .child(div().child("A script asked Lightair to quit. You're still live."))
                        .child(
                            Button::new("banner-stop")
                                .label("Stop and quit")
                                .small()
                                .outline()
                                .text_color(tok::error())
                                .on_click(cx.listener(|this, _, _, cx| this.stop_and_quit(cx))),
                        )
                        .child(Button::new("banner-dismiss").label("Dismiss").small().ghost().on_click(cx.listener(
                            |this, _, _, cx| {
                                this.quit_banner = None;
                                cx.notify();
                            },
                        ))),
                )
                .into_any_element(),
        )
    }
}

/// macOS: the system's "may the app terminate?" question, which GPUI doesn't forward.
#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use objc2::runtime::{AnyClass, AnyObject, Sel};
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSString;

    const TERMINATE_CANCEL: usize = 0;
    const TERMINATE_NOW: usize = 1;

    fn code(s: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*s)
    }

    /// Adds `applicationShouldTerminate:` to GPUI's application delegate.
    pub fn install() {
        let Some(cls) = AnyClass::get(c"GPUIApplicationDelegate") else {
            tracing::warn!("quit question: no application delegate to hook");
            return;
        };
        let imp: extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize = should_terminate;
        unsafe {
            let added = objc2::ffi::class_addMethod(
                cls as *const AnyClass as *mut _,
                sel!(applicationShouldTerminate:),
                std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> usize, unsafe extern "C-unwind" fn()>(imp),
                c"Q@:@".as_ptr(),
            );
            if !added.as_bool() {
                tracing::warn!("quit question: the delegate already answers it");
            }
        }
    }

    extern "C-unwind" fn should_terminate(_this: &AnyObject, _: Sel, _app: *mut AnyObject) -> usize {
        std::panic::catch_unwind(decide).unwrap_or(TERMINATE_NOW)
    }

    fn decide() -> usize {
        if APPROVED.load(Ordering::SeqCst) || !busy() {
            return TERMINATE_NOW;
        }
        unsafe {
            let mgr: *mut AnyObject = msg_send![class!(NSAppleEventManager), sharedAppleEventManager];
            let event: *mut AnyObject = msg_send![mgr, currentAppleEvent];
            let enum_param = |keyword: &[u8; 4]| -> Option<u32> {
                if event.is_null() {
                    return None;
                }
                let d: *mut AnyObject = msg_send![event, paramDescriptorForKeyword: code(keyword)];
                if d.is_null() { None } else { Some(msg_send![d, enumCodeValue]) }
            };
            // the system shutting down, restarting or logging out names why ("why?" ≠ plain quit)
            let shutdown = enum_param(b"why?").is_some_and(|why| why != code(b"quit"));
            if shutdown {
                stop_and_wait(Duration::from_secs(8));
                let _ = std::fs::write(marker(), b"");
                return TERMINATE_NOW;
            }
            // `quit saving no`: stop cleanly and quit
            if enum_param(b"savo") == Some(code(b"no  ")) {
                stop_and_wait(Duration::from_secs(30));
                return TERMINATE_NOW;
            }
            // everything was stopped a moment ago: as soon as the files are finished
            if runtime().only_finishing() && !crate::quick::busy() {
                if let Some(tx) = TO_UI.get() {
                    let _ = tx.unbounded_send(Msg::Finishing);
                }
                return TERMINATE_CANCEL;
            }
            if event.is_null() {
                // asked by the system with no event (the Dock): the sheet asks the person
                if let Some(tx) = TO_UI.get() {
                    let _ = tx.unbounded_send(Msg::Ask);
                }
                return TERMINATE_CANCEL;
            }
            // a plain quit from a script: refused, with a message it can read
            let reply: *mut AnyObject = msg_send![mgr, currentReplyAppleEvent];
            if !reply.is_null() {
                let words = NSString::from_str(
                    "Lightair is live, so it didn't quit. Stop the stream first, or use \"quit saving no\" to stop it and quit.",
                );
                let d: *mut AnyObject = msg_send![class!(NSAppleEventDescriptor), descriptorWithString: &*words];
                let _: () = msg_send![reply, setParamDescriptor: d, forKeyword: code(b"errs")];
                let num: i32 = -128;
                let n: *mut AnyObject = msg_send![class!(NSAppleEventDescriptor), descriptorWithInt32: num];
                let _: () = msg_send![reply, setParamDescriptor: n, forKeyword: code(b"errn")];
            }
            if let Some(tx) = TO_UI.get() {
                let _ = tx.unbounded_send(Msg::Refused);
            }
            TERMINATE_CANCEL
        }
    }
}
