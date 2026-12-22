//! The Inspector's Source section and its picker: which camera, display, window, app,
//! microphone or file a object shows. Changing it changes the source, so it changes in every scene
//! that uses it. And the Capture section (docs/plans/capture-properties.md): how a camera,
//! capture card or screen is captured (its size, frame rate, colour, Buffering, pointer), with a
//! line of what runs now, read again on the studio's 1 Hz tick by a view of its own.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Id, Source, kinds};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::ScrollY;
use crate::ui::{self, tok};

/// The open source picker.
pub(super) struct SourcePicker {
    source: Id,
    search: Entity<InputState>,
    _events: Subscription,
}

/// The setting that picks the source for a source kind (screen capture depends on its mode).
pub(super) fn device_key(kind: &str, settings: &Value) -> Option<&'static str> {
    kinds::device_key(kind, settings)
}

fn file_key(kind: &str) -> Option<&'static str> {
    match kind {
        "image_source" => Some("file"),
        "ffmpeg_source" => Some("local_file"),
        lightair_host::avatar::KIND => Some("file"),
        _ => None,
    }
}

fn merged(settings: &Value, key: &str, value: Value) -> Value {
    let mut s = if settings.is_object() { settings.clone() } else { json!({}) };
    s[key] = value;
    s
}

/// A game source's first choice: no game in particular ("any full-screen application", its window
/// unset), when it matches the search `query` (lowercase). `None` for any other source.
fn any_game(source: &Source, query: &str) -> Option<Choice> {
    let game = source.kind == kinds::SCREEN && source.settings["mode"].as_i64() == Some(kinds::GAME);
    (game && (query.is_empty() || "any full-screen application".contains(query))).then(|| Choice {
        title: "Any full-screen application".into(),
        detail: String::new(),
        group: "Any".into(),
        value: Value::Null,
    })
}

/// "[App] Title" (macOS) or "[app.exe]: Title" (Windows): the app and the window's title.
fn app_and_title(label: &str) -> (String, String) {
    match label.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((app, title)) => (app.trim().to_string(), title.trim_start_matches(':').trim().to_string()),
        None => (String::new(), label.to_string()),
    }
}

/// One choice, split for display: what it is (title), what it belongs to or measures (detail).
#[derive(Clone)]
pub(super) struct Choice {
    pub title: String,
    pub detail: String,
    pub group: String,
    pub value: Value,
}

/// A choice's value as the platform's window list gives it (a window's number, or a string).
fn value_text(v: &Value) -> String {
    v.as_str().map(str::to_owned).unwrap_or_else(|| v.to_string())
}

/// Turns the system's labels into titles: "[App] Window title" for windows, "Name: WxH @ x,y" for
/// displays. Drops placeholders, and the windows `hide` says to (Lightair's and the system's:
/// [`lightair_platform::apps::hide_window`]). (`key` is the portable setting.)
pub(super) fn choices(key: &str, options: &[(String, Value)], hide: impl Fn(&Value) -> bool) -> Vec<Choice> {
    let mut out = Vec::new();
    for (label, value) in options {
        let label = label.trim();
        if label.is_empty() {
            continue;
        }
        let choice = match key {
            "window" => {
                let (app, title) = app_and_title(label);
                if hide(value) || title.is_empty() {
                    continue;
                }
                Choice { title, detail: app.clone(), group: app, value: value.clone() }
            }
            "display" => {
                let (name, rest) = label.split_once(": ").unwrap_or((label, ""));
                let size = rest.split(" @").next().unwrap_or("").replace('x', " × ");
                // (a monitor that reports no name of its own, as a laptop's panel may)
                let title =
                    if name.trim().is_empty() { format!("Display {}", out.len() + 1) } else { name.to_string() };
                Choice { title, detail: size, group: String::new(), value: value.clone() }
            }
            "app" => {
                // Windows lists the app's windows: the app is what's shown
                let (app, title) = app_and_title(label);
                let (app, detail) = if app.is_empty() { (title, String::new()) } else { (app, title) };
                if hide(value) {
                    continue;
                }
                Choice {
                    title: app.trim_end_matches(".exe").to_string(),
                    detail,
                    group: String::new(),
                    value: value.clone(),
                }
            }
            _ => Choice { title: label.to_string(), detail: String::new(), group: String::new(), value: value.clone() },
        };
        out.push(choice);
    }
    out
}

impl StudioWindow {
    fn source_options(
        &self,
        source: Id,
        key: &'static str,
        refresh: bool,
        cx: &mut Context<Self>,
    ) -> Vec<(String, Value)> {
        let cache_key = (source, key);
        let cached = self.source_cache.borrow().get(&cache_key).cloned();
        if !refresh && let Some(list) = cached {
            return list;
        }
        // asked in the background: a camera's devices take DirectShow a while, and the engine
        // may be busy (opening a camera): what's known meanwhile, then a redraw with the list
        if self.source_asked.borrow_mut().insert(cache_key) {
            let (tx, rx) = futures_channel::oneshot::channel();
            self.studio.read(cx).engine().post(move |s| {
                let _ = tx.send(s.reconciler.source_options(source, key));
            });
            cx.spawn(async move |this, cx| {
                let mut list = rx.await.unwrap_or_default();
                // windows not to capture (the system's) left out here, on a thread of its own:
                // asking takes a window list each
                if matches!(key, "window" | "app") {
                    list = cx
                        .background_executor()
                        .spawn(async move {
                            list.into_iter()
                                .filter(|(_, v)| !lightair_platform::apps::hide_window(&value_text(v)))
                                .collect()
                        })
                        .await;
                }
                let _ = this.update(cx, |this, cx| {
                    this.source_asked.borrow_mut().remove(&cache_key);
                    this.source_cache.borrow_mut().insert(cache_key, list);
                    cx.notify();
                });
            })
            .detach();
        }
        cached.unwrap_or_default()
    }

    fn replace_file(&mut self, source: Id, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        // an avatar's model: only the formats Lightair loads
        let avatar = self
            .studio
            .read(cx)
            .workspace()
            .sources
            .get(&source)
            .is_some_and(|i| i.kind == lightair_host::avatar::KIND);
        let picked = if avatar {
            crate::file_pick::pick(crate::file_pick::AVATAR, cx)
        } else {
            let (tx, rx) = futures_channel::oneshot::channel();
            let paths = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            });
            cx.spawn(async move |_, _| {
                let path = match paths.await {
                    Ok(Ok(Some(paths))) => paths.into_iter().next(),
                    _ => None,
                };
                let _ = tx.send(path);
            })
            .detach();
            rx
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(path)) = picked.await else { return };
            let _ = this.update(cx, |this, cx| {
                let workspace = this.studio.read(cx).workspace().clone();
                let Some(i) = workspace.sources.get(&source) else { return };
                let settings = merged(&i.settings, key, json!(path.to_string_lossy()));
                this.exec(Command::SetSourceSettings { source, settings }, cx);
            });
        })
        .detach();
    }

    pub(super) fn open_source_picker(&mut self, source: Id, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        search.update(cx, |s, cx| s.focus(window, cx));
        let events = cx.subscribe_in(&search, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        // Fresh lists: windows come and go.
        let workspace = self.studio.read(cx).workspace().clone();
        if let Some(i) = workspace.sources.get(&source)
            && let Some(key) = device_key(&i.kind, &i.settings)
        {
            self.source_options(source, key, true, cx);
        }
        self.source_picker = Some(SourcePicker { source, search, _events: events });
        cx.notify();
    }

    fn close_source_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.source_picker = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The label for a source's current source, from the cached list.
    fn current_source(&self, source: &Source, cx: &mut Context<Self>) -> Option<(String, String)> {
        let key = device_key(&source.kind, &source.settings)?;
        let current = source.settings[key].clone();
        let list = choices(key, &self.source_options(source.id, key, false, cx), |_| false);
        // the list still coming (asked in the background): not "Not available" meanwhile
        if list.is_empty() && self.source_asked.borrow().contains(&(source.id, key)) {
            return Some(("…".into(), String::new()));
        }
        Some(match list.into_iter().find(|c| c.value == current) {
            Some(c) => (c.title, c.detail),
            None if current.is_null() || current == json!("") || current == json!(0) => {
                ("Choose…".into(), String::new())
            }
            None => ("Not available".into(), "Pick another".into()),
        })
    }

    /// The Source section for a source, if its kind has a choosable source.
    pub(super) fn source_section(&self, source: &Source, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = source.id;
        if let Some(key) = file_key(&source.kind) {
            let avatar = source.kind == lightair_host::avatar::KIND;
            let path = source.settings[key].as_str().unwrap_or("");
            let name =
                std::path::Path::new(path).file_name().map_or("No file".into(), |n| n.to_string_lossy().into_owned());
            return Some(
                self.section("Source", None, cx)
                    .child(
                        self.source_chip(
                            "source-file",
                            ui::source_icon(&source.kind),
                            name,
                            String::new(),
                            if avatar { "Change" } else { "Replace…" },
                        )
                        // an avatar's model: from the avatar library
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if avatar {
                                this.open_avatar_library(Some(id), window, cx)
                            } else {
                                this.replace_file(id, key, window, cx)
                            }
                        })),
                    )
                    .children(
                        (!avatar).then(|| self.cant_read_line(lightair_host::media_source::cant_read(id))).flatten(),
                    )
                    .children(if source.kind == "ffmpeg_source" {
                        self.deinterlace_rows(id, &source.settings, cx)
                    } else {
                        Vec::new()
                    })
                    .into_any_element(),
            );
        }
        let (title, detail) = self.current_source(source, cx)?;
        let icon = source_icon(&source.kind, &source.settings);
        // a camera's (or a phone's) sound: in the mixer or not (without a track it's silent); not
        // offered for a device with no sound of its own (a plain webcam), unless a track is there
        // to take away
        let track = self.studio.read(cx).workspace().tracks.iter().find(|t| t.source == id).map(|t| t.id);
        let device = source.settings["device"].as_str().filter(|d| !d.is_empty()).map(str::to_string);
        let has_sound = device.as_ref().and_then(|d| HAS_SOUND.get(d));
        let sound = (source.kind == kinds::CAMERA && (track.is_some() || has_sound != Some(false))).then(|| {
            let tip = if has_sound == Some(false) {
                "This device has no sound of its own: its strip in the mixer stays silent."
            } else {
                "On to hear its own sound: an iPhone's or iPad's by cable, or a capture card's. It gets a strip in the mixer."
            };
            let cmd = match track {
                Some(track) => Command::RemoveTrack { track },
                None => Command::AddTrack { track: lightair_model::Track::new(&source.name, id), index: None },
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_size(px(12.)).child("Sound in the mixer"))
                        .child(crate::ui::info("source-sound-info", tip)),
                )
                .child(super::settings::switch("source-sound", track.is_some()).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
        });
        Some(
            self.section("Source", None, cx)
                .child(
                    self.source_chip("source-device", icon, title, detail, "Change")
                        .on_click(cx.listener(move |this, _, window, cx| this.open_source_picker(id, window, cx))),
                )
                .children(sound)
                .into_any_element(),
        )
    }

    /// A full-width row: icon, value with a detail line, and an action word.
    pub(super) fn source_chip(
        &self,
        id: &'static str,
        icon: &'static str,
        value: String,
        detail: String,
        action: &'static str,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(40.))
            .px_2()
            .py_1()
            .rounded(px(8.))
            .bg(tok::bg_raised())
            .cursor_pointer()
            .hover(|d| d.bg(tok::bg_selected()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .size(px(28.))
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().min_w_0().truncate().text_size(px(12.)).child(value))
                    .when(!detail.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(tok::text_tertiary())
                                .child(detail),
                        )
                    }),
            )
            .child(div().flex_none().text_size(px(11.)).text_color(tok::text_tertiary()).child(action))
    }

    /// The picker dialog: mode (screen capture), search, and the choices as cards or, for windows,
    /// grouped by app.
    pub(super) fn source_picker_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.source_picker.as_ref()?;
        let workspace = self.studio.read(cx).workspace().clone();
        let source = workspace.sources.get(&picker.source)?.clone();
        let key = device_key(&source.kind, &source.settings)?;
        let id = source.id;
        let query = picker.search.read(cx).value().to_lowercase();
        let current = source.settings[key].clone();
        let mut list: Vec<Choice> = choices(key, &self.source_options(id, key, false, cx), |_| false)
            .into_iter()
            .filter(|c| {
                query.is_empty() || c.title.to_lowercase().contains(&query) || c.detail.to_lowercase().contains(&query)
            })
            .collect();
        // a game: first, no game in particular (whatever is full screen in front)
        if let Some(any) = any_game(&source, &query) {
            list.insert(0, any);
        }
        let icon = source_icon(&source.kind, &source.settings);
        let title = match key {
            "device" if source.kind == kinds::CAMERA => "Choose a camera",
            "device" => "Choose a microphone",
            "display" => "Choose a display",
            "window" => "Choose a window",
            "app" => "Choose an app",
            _ => "Choose a source",
        };

        let card = |i: usize, c: &Choice, cx: &mut Context<Self>| {
            let selected = c.value == current;
            let settings = merged(&source.settings, key, c.value.clone());
            let (kind, value, title) = (source.kind.clone(), c.value.clone(), c.title.clone());
            div()
                .id(("source-choice", i))
                .flex()
                .items_center()
                .gap_3()
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(if selected { tok::accent_primary() } else { tok::bg_panel() })
                .when(selected, |d| d.bg(tok::bg_selected()))
                .cursor_pointer()
                .hover(|d| d.bg(tok::bg_selected()))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(tok::bg_app())
                        .child(ui::icon(icon).size(px(16.)).text_color(tok::text())),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().min_w_0().truncate().child(c.title.clone()))
                        .when(!c.detail.is_empty() && key != "window", |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(tok::text_tertiary())
                                    .child(c.detail.clone()),
                            )
                        }),
                )
                .when(selected, |d| d.child(ui::icon("check").size(px(14.)).text_color(tok::accent_primary())))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // a microphone takes the device's name (System Default for the system's)
                    let cmd = if crate::console::is_mic(&kind) {
                        let w = this.studio.read(cx).workspace().clone();
                        crate::console::repoint(
                            &w,
                            id,
                            settings.clone(),
                            &crate::console::mic_name(&value_text(&value), &title),
                        )
                    } else {
                        Some(Command::SetSourceSettings { source: id, settings: settings.clone() })
                    };
                    if let Some(cmd) = cmd {
                        this.exec(cmd, cx);
                    }
                    this.close_source_picker(window, cx);
                }))
        };

        let mut body =
            div().id("source-body").flex().flex_col().gap_1().flex_shrink(1.).min_h_0().scroll_y("source-body");
        if list.is_empty() {
            body = body.child(div().p_4().text_center().text_color(tok::text_tertiary()).child("Nothing found"));
        } else if key == "window" {
            // Windows, grouped under their app.
            let mut groups: Vec<(String, Vec<(usize, Choice)>)> = Vec::new();
            for (i, c) in list.into_iter().enumerate() {
                match groups.iter_mut().find(|(g, _)| *g == c.group) {
                    Some((_, items)) => items.push((i, c)),
                    None => groups.push((c.group.clone(), vec![(i, c)])),
                }
            }
            for (app, items) in groups {
                body = body.child(
                    div()
                        .pt_2()
                        .px_1()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::text_tertiary())
                        .child(if app.is_empty() { "OTHER".into() } else { app.to_uppercase() }),
                );
                for (i, c) in items {
                    body = body.child(card(i, &c, cx));
                }
            }
        } else {
            let mut grid = div().grid().grid_cols(2).gap_1();
            for (i, c) in list.iter().enumerate() {
                grid = grid.child(card(i, c, cx));
            }
            body = body.child(grid);
        }

        let mode = (source.kind == kinds::SCREEN).then(|| {
            let m = source.settings["mode"].as_i64().unwrap_or(kinds::DISPLAY);
            self.segmented(
                "capture-mode",
                [(kinds::DISPLAY, "Display"), (kinds::WINDOW, "Window"), (kinds::APP, "App"), (kinds::GAME, "Game")]
                    .into_iter()
                    // game capture is Windows's
                    .filter(|(v, _)| *v != kinds::GAME || cfg!(windows))
                    .map(|(v, label)| {
                        (
                            label,
                            Command::SetSourceSettings {
                                source: id,
                                settings: merged(&source.settings, "mode", json!(v)),
                            },
                            m == v,
                        )
                    })
                    .collect(),
                cx,
            )
        });

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(80.))
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_source_picker(window, cx)),
                )
                .child(
                    div()
                        .id("source-picker")
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w(px(560.))
                        .max_h(px(560.))
                        .p_3()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                            if ev.keystroke.key == "escape" {
                                this.close_source_picker(window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div().flex_none().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(px(11.))
                                        .text_color(tok::text_tertiary())
                                        .child(format!("for {}", source.name)),
                                ),
                        )
                        .children(mode)
                        .child(TextInput::new(&picker.search))
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

// ---------------------------------------------------------------- the Capture section

/// Whether a camera brings its own sound, by its id (`None`: can't be told here), looked at again
/// every five seconds off the UI thread.
static HAS_SOUND: crate::slow::SlowMap<String, Option<bool>> =
    crate::slow::SlowMap::new(std::time::Duration::from_secs(5), |id| lightair_capture::camera::has_sound(id));

/// A camera's formats by its id, listed again every ten seconds off the UI thread.
static FORMATS: crate::slow::SlowMap<String, Vec<lightair_capture::camera::Format>> =
    crate::slow::SlowMap::new(std::time::Duration::from_secs(10), |id| {
        lightair_capture::camera::formats(id).unwrap_or_default()
    });

/// The width of the Capture section's labels ("Colour range").
const CAPTURE_LABEL_W: f32 = 84.;

/// Whether deinterlacing is offered: Lightair's GPU pass for it is macOS's so far.
const DEINTERLACE: bool = cfg!(target_os = "macos");

/// Whether the colour range and space can be chosen here: Lightair reads a camera's YCbCr
/// pictures itself (macOS, and Windows through Media Foundation's).
const COLOUR_CHOOSABLE: bool = cfg!(any(target_os = "macos", windows));

/// `settings` with `key` set to `value`, or taken out for `None` (Auto).
fn with_or_without(settings: &Value, key: &str, value: Option<Value>) -> Value {
    let mut s = if settings.is_object() { settings.clone() } else { json!({}) };
    match value {
        Some(v) => s[key] = v,
        None => {
            if let Some(m) = s.as_object_mut() {
                m.remove(key);
            }
        }
    }
    s
}

/// "Raw", as the Capture section's labels.
fn take_label() -> Div {
    div().flex_none().w(px(CAPTURE_LABEL_W)).text_size(px(12.)).text_color(tok::text_secondary()).child("Raw")
}

/// The fastest refresh rate of the displays (Hz; 0 when none is known), looked at again at most
/// every 10 s (a display plugged in or its rate changed).
fn fastest_display_hz() -> f64 {
    static SEEN: std::sync::Mutex<Option<(std::time::Instant, f64)>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, hz)) = *seen
        && at.elapsed() < std::time::Duration::from_secs(10)
    {
        return hz;
    }
    let hz = crate::setup::displays().iter().filter_map(|d| d.hz).fold(0.0, f64::max);
    *seen = Some((std::time::Instant::now(), hz));
    hz
}

/// A frame rate as the Inspector writes it: "60", "29.97".
fn rate_text(fps: f64) -> String {
    if (fps - fps.round()).abs() < 0.01 { format!("{:.0}", fps.round()) } else { format!("{fps:.2}") }
}

/// A device's sizes, one per short side (its largest), largest first.
fn sizes(formats: &[lightair_capture::camera::Format]) -> Vec<(u32, u32)> {
    let mut by_short: Vec<(u32, u32)> = Vec::new();
    for f in formats {
        let short = f.size.0.min(f.size.1);
        if short == 0 {
            continue;
        }
        match by_short.iter_mut().find(|(w, h)| (*w).min(*h) == short) {
            Some(size) if (f.size.0 as u64 * f.size.1 as u64) > (size.0 as u64 * size.1 as u64) => *size = f.size,
            Some(_) => {}
            None => by_short.push(f.size),
        }
    }
    by_short.sort_by_key(|(w, h)| std::cmp::Reverse((*w).min(*h)));
    by_short
}

/// The frame rates a device runs at (at the short side `height`, when chosen): each range's
/// fastest and slowest and the usual rates between, fastest first.
fn rates(formats: &[lightair_capture::camera::Format], height: Option<u32>) -> Vec<f64> {
    const USUAL: [f64; 9] = [240.0, 120.0, 60.0, 59.94, 50.0, 30.0, 29.97, 25.0, 24.0];
    let mut out: Vec<f64> = Vec::new();
    let mut add = |fps: f64| {
        if fps >= 1.0 && !out.iter().any(|r| (r - fps).abs() < 0.01) {
            out.push(fps);
        }
    };
    for f in formats.iter().filter(|f| height.is_none_or(|h| f.size.0.min(f.size.1) == h)) {
        for r in &f.fps {
            add(r.max);
            for u in USUAL.into_iter().filter(|u| *u >= r.min - 0.01 && *u <= r.max + 0.01) {
                add(u);
            }
        }
    }
    out.sort_by(|a, b| b.total_cmp(a));
    out
}

thread_local! {
    /// The status line's own view, by source (each redraws once a second; the window doesn't).
    static STATUS_LINES: RefCell<HashMap<Id, Entity<CaptureStatusLine>>> = RefCell::new(HashMap::new());
}

/// The line of what a capture runs now: its size, frame rate and format, and a camera's delay
/// from its timestamp to Lightair (with Buffering's, when on). Drawn again only when what it says
/// changes (read on the studio's 1 Hz tick).
struct CaptureStatusLine {
    source: Id,
    camera: bool,
    shown: Option<StatusText>,
}

/// What the status line says: what runs, and a camera's delay with its ⓘ.
#[derive(Clone, PartialEq)]
struct StatusText {
    what: String,
    delay: Option<(String, String)>,
}

impl CaptureStatusLine {
    fn read(&self) -> Option<StatusText> {
        let st = lightair_preview::capture_status(self.source)?;
        let mut what = format!("{}×{}", st.size.0, st.size.1);
        if st.fps > 0.0 {
            what.push_str(&format!(" · {} fps", rate_text(st.fps)));
        }
        if let Some(f) = st.format.as_ref().filter(|f| !f.is_empty()) {
            what.push_str(&format!(" · {f}"));
        }
        let delay = st.delay_ms.filter(|_| self.camera).map(|delay| match st.buffering_ms {
            Some(b) => (format!("{:.0} ms", delay + b), format!("{delay:.0} ms from the device, {b:.0} ms buffering")),
            None => (format!("{delay:.0} ms"), "From the device taking the picture to Lightair".to_string()),
        });
        Some(StatusText { what, delay })
    }
}

impl Render for CaptureStatusLine {
    fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.shown = self.read();
        let mono = |text: String| {
            div().text_size(px(11.)).font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(text)
        };
        let line = div().flex().items_center().gap_2().h(px(24.)).px_2().rounded(px(6.)).bg(tok::bg_app()).child(
            div().flex_none().size(px(6.)).rounded_full().bg(if self.shown.is_some() {
                tok::ok()
            } else {
                tok::text_tertiary()
            }),
        );
        let Some(text) = self.shown.clone() else {
            return line.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(tok::text_tertiary())
                    .child("Not running"),
            );
        };
        line.child(div().flex_1().min_w_0().truncate().child(mono(text.what))).children(text.delay.map(
            |(shown, tip)| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(mono(shown))
                    .child(ui::info(SharedString::from(format!("capture-delay-info-{}", self.source)), tip))
            },
        ))
    }
}

impl StudioWindow {
    /// The status line's view for `source` (made the first time; it redraws on the studio's 1 Hz
    /// tick).
    fn capture_status_line(&self, source: Id, camera: bool, cx: &mut Context<Self>) -> Entity<CaptureStatusLine> {
        if let Some(line) = STATUS_LINES.with(|l| l.borrow().get(&source).cloned()) {
            line.update(cx, |l, _| l.camera = camera);
            return line;
        }
        let studio = self.studio.clone();
        let line = cx.new(|cx| {
            // drawn again when what it says changed
            cx.subscribe(&studio, |line: &mut CaptureStatusLine, _, _: &crate::studio::StatsRead, cx| {
                if line.read() != line.shown {
                    cx.notify();
                }
            })
            .detach();
            CaptureStatusLine { source, camera, shown: None }
        });
        STATUS_LINES.with(|l| l.borrow_mut().insert(source, line.clone()));
        line
    }

    /// A labelled dropdown of the Capture section: `value` (and a dimmer `detail`, what Auto chose),
    /// its choices (label, chosen, what choosing runs), and an ⓘ or the slot one would take.
    #[allow(clippy::too_many_arguments)]
    fn capture_menu(
        &self,
        id: &'static str,
        label: &'static str,
        value: String,
        detail: Option<String>,
        options: Vec<(String, bool, Command)>,
        info: Option<(&'static str, &'static str)>,
        cx: &mut Context<Self>,
    ) -> Div {
        self.menu_row(CAPTURE_LABEL_W, id, label, value, detail, options, info, cx)
    }

    /// A labelled dropdown row (the Capture section's look) with a label `label_w` wide.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn menu_row(
        &self,
        label_w: f32,
        id: impl Into<ElementId>,
        label: &'static str,
        value: String,
        detail: Option<String>,
        options: Vec<(String, bool, Command)>,
        info: Option<(&'static str, &'static str)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let me = cx.entity().downgrade();
        let shown = div()
            .flex_1()
            .min_w_0()
            .flex()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(12.))
            .text_color(tok::text())
            .child(value)
            .children(
                detail
                    .map(|d| div().min_w_0().truncate().text_color(tok::text_tertiary()).child(format!("\u{a0}· {d}"))),
            );
        let menu = Button::new(id)
            .small()
            .outline()
            .w_full()
            .h(px(28.))
            .px_2()
            .child(shown)
            .child(ui::icon("chevrons-up-down").size(px(12.)).text_color(tok::text_secondary()))
            .dropdown_menu(move |mut m, _, _| {
                for (label, on, cmd) in options.clone() {
                    let me = me.clone();
                    m = m.item(PopupMenuItem::new(label).checked(on).on_click(move |_, _, cx| {
                        if !on && let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.exec(cmd.clone(), cx));
                        }
                    }));
                }
                m
            });
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(label_w))
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(menu))
            .child(match info {
                Some((key, text)) => ui::info(key, text).into_any_element(),
                None => div().w(px(12.)).flex_none().into_any_element(),
            })
    }

    /// The Deinterlace row of a camera, capture card or media source, and (with a mode on) its
    /// Field order row. Off unless chosen; a source whose pictures say they're interlaced shows
    /// "Off · interlaced source".
    fn deinterlace_rows(&self, id: Id, s: &Value, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use lightair_host::deinterlace::{Mode, Order, Setting};
        if !DEINTERLACE {
            return Vec::new();
        }
        let set = {
            let s = s.clone();
            move |key: &str, value: Option<Value>| Command::SetSourceSettings {
                source: id,
                settings: with_or_without(&s, key, value),
            }
        };
        let setting = Setting::from_json(s);
        let detail = (!setting.on() && lightair_host::deinterlace::interlaced(id) == Some(true))
            .then(|| "interlaced source".to_string());
        let options = Mode::ALL
            .into_iter()
            .map(|m| {
                let value = (m != Mode::Off).then(|| json!(m.key()));
                (m.label().to_string(), m == setting.mode, set("deinterlace", value))
            })
            .collect();
        let mut rows = vec![self.capture_menu(
            "capture-deinterlace",
            "Deinterlace",
            setting.mode.label().to_string(),
            detail,
            options,
            Some((
                "capture-deinterlace-info",
                "Moving edges comb-like, as if drawn with teeth? The picture is interlaced. Bob and Adaptive double the frame rate; Adaptive keeps the most detail.",
            )),
            cx,
        )
        .into_any_element()];
        // Field order grows open under it with a mode on, and closes when it's off
        let options = Order::ALL
            .into_iter()
            .map(|o| (o.label().to_string(), o == setting.order, set("field_order", o.key().map(|k| json!(k)))))
            .collect();
        rows.push(ui::motion::reveal("capture-field-order-row", 8., setting.on(), || {
            self.capture_menu(
                "capture-field-order",
                "Field order",
                setting.order.label().to_string(),
                None,
                options,
                Some((
                    "capture-field-order-info",
                    "Motion jerking back and forth? Try the other order. Auto uses what the source says.",
                )),
                cx,
            )
        }));
        rows
    }

    /// A labelled switch of the Capture section.
    fn capture_switch(
        &self,
        id: &'static str,
        label: &'static str,
        info: Option<(&'static str, &'static str)>,
        on: bool,
        cmd: Command,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(label))
                    .children(info.map(|(key, text)| ui::info(key, text))),
            )
            .child(ui::switch(id, on).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
    }

    /// How often a raw take records this screen: the canvas's rate, or 30, 60 or 120 (120 only
    /// where a display shows 120; docs/plans/screen-studio-leftovers.md, SS3-2).
    fn take_rate_row(&self, source: &Source, cx: &mut Context<Self>) -> Div {
        let (id, settings) = (source.id, source.settings.clone());
        let now = kinds::take_fps(&settings);
        let canvas = match self.studio.read(cx).workspace().primary_canvas().fps().round() as u32 {
            24 => "Canvas · 24",
            25 => "Canvas · 25",
            30 => "Canvas · 30",
            50 => "Canvas · 50",
            60 => "Canvas · 60",
            100 => "Canvas · 100",
            120 => "Canvas · 120",
            _ => "Canvas",
        };
        let fastest = fastest_display_hz();
        let mut rates = vec![(canvas, None), ("30", Some(30)), ("60", Some(60))];
        let offers_120 = fastest >= 119.0 || now == Some(120);
        if offers_120 {
            rates.push(("120", Some(120)));
        }
        let mut about = "How often a recording with Raw on keeps this screen. Canvas follows the canvas's rate. 120 needs a 120 Hz display, and makes bigger files and more work for the Mac. Cameras record at their own rate.".to_string();
        if !offers_120 && fastest > 0.0 {
            about += &format!(" This display runs at {fastest:.0} Hz, so 120 isn't offered.");
        }
        let options = rates.iter().map(|(name, fps)| (*name, *fps == now)).collect();
        let pick = move |this: &mut Self, i: usize, cx: &mut Context<Self>| {
            let settings = with_or_without(&settings, kinds::TAKE_FPS, rates[i].1.map(|f| json!(f)));
            this.exec(Command::SetSourceSettings { source: id, settings }, cx)
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(take_label())
            .child(div().flex_1().min_w_0().child(crate::zoom_clicks::choices("capture-take-fps", options, pick, cx)))
            .child(ui::info("capture-take-info", about))
    }

    /// A camera's Background section: whether a raw take keeps its background blur or removal
    /// apart, so the Editor can change it.
    pub(super) fn background_section(&self, source: &Source, cx: &mut Context<Self>) -> Option<AnyElement> {
        if source.kind != kinds::CAMERA {
            return None;
        }
        let on = kinds::take_background(&source.settings);
        let settings = with_or_without(&source.settings, kinds::TAKE_BACKGROUND, on.then_some(json!(false)));
        let cmd = Command::SetSourceSettings { source: source.id, settings };
        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(24.))
            .child(take_label())
            .child(ui::switch_small("background-take", on).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text()).child(if on { "Can be changed later" } else { "Recorded as it is" }))
            .child(ui::info("background-take-info", "On: a recording with Raw on keeps this camera's background blur or removal apart, so it can be changed in the Editor. Off: the camera is recorded as it is."));
        Some(self.section("Background", None, cx).child(row).into_any_element())
    }

    /// The Capture section for a camera, capture card or screen: how it's captured, and what runs.
    pub(super) fn capture_section(&self, source: &Source, cx: &mut Context<Self>) -> Option<AnyElement> {
        let camera = source.kind == kinds::CAMERA;
        if !camera && source.kind != kinds::SCREEN {
            return None;
        }
        let id = source.id;
        let s = source.settings.clone();
        let set = {
            let s = s.clone();
            move |key: &str, value: Option<Value>| Command::SetSourceSettings {
                source: id,
                settings: with_or_without(&s, key, value),
            }
        };
        let status = lightair_preview::capture_status(id);
        let auto_fps = lightair_preview::capture_auto_fps(self.studio.read(cx).workspace());
        let chosen_fps = s["fps"].as_f64().filter(|f| *f > 0.0);
        let formats = match s["device"].as_str().filter(|d| camera && !d.is_empty() && *d != "default") {
            Some(device) => FORMATS.get(&device.to_string()),
            None => Vec::new(),
        };
        let mut section = self.section("Capture", None, cx);

        if camera {
            // Resolution: Auto (the device's own best, or what it runs) or one of its sizes
            let height = s["height"].as_u64().map(|h| h as u32);
            let sizes = sizes(&formats);
            let size_text = |(w, h): (u32, u32)| format!("{w}×{h}");
            let (value, detail) = match height {
                None => ("Auto".to_string(), status.as_ref().map(|st| size_text(st.size))),
                Some(h) => (
                    sizes
                        .iter()
                        .find(|(sw, sh)| (*sw).min(*sh) == h)
                        .map_or_else(|| format!("{h}p"), |sz| size_text(*sz)),
                    None,
                ),
            };
            let mut options = vec![("Auto".to_string(), height.is_none(), set("height", None))];
            for size in &sizes {
                let short = size.0.min(size.1);
                options.push((size_text(*size), height == Some(short), set("height", Some(json!(short)))));
            }
            section =
                section.child(self.capture_menu("capture-resolution", "Resolution", value, detail, options, None, cx));
        }

        // Frame rate: Auto (the canvases' fastest) or the device's rates (a screen's usual ones)
        let fps_options: Vec<f64> = if camera {
            rates(&formats, s["height"].as_u64().map(|h| h as u32))
        } else {
            vec![120.0, 60.0, 50.0, 30.0, 25.0, 24.0]
        };
        let (value, detail) = match chosen_fps {
            None => (
                "Auto".to_string(),
                Some(format!(
                    "{} fps",
                    rate_text(status.as_ref().filter(|st| st.fps > 0.0).map_or(auto_fps, |st| st.fps))
                )),
            ),
            Some(f) => (format!("{} fps", rate_text(f)), None),
        };
        let mut options = vec![("Auto".to_string(), chosen_fps.is_none(), set("fps", None))];
        for f in fps_options {
            let on = chosen_fps.is_some_and(|c| (c - f).abs() < 0.01);
            options.push((format!("{} fps", rate_text(f)), on, set("fps", Some(json!(f)))));
        }
        section = section.child(self.capture_menu("capture-fps", "Frame rate", value, detail, options, None, cx));
        if !camera {
            section = section.child(self.take_rate_row(source, cx));
        }

        if camera && COLOUR_CHOOSABLE {
            let range = match s["color_range"].as_str() {
                Some("full") => Some(true),
                Some("partial") | Some("limited") => Some(false),
                _ => None,
            };
            let seen_range =
                status.as_ref().and_then(|st| st.full_range).map(|f| if f { "Full" } else { "Limited" }.to_string());
            let (value, detail) = match range {
                None => ("Auto".to_string(), seen_range),
                Some(true) => ("Full (0–255)".to_string(), None),
                Some(false) => ("Limited (16–235)".to_string(), None),
            };
            let options = vec![
                ("Auto".to_string(), range.is_none(), set("color_range", None)),
                ("Limited (16–235)".to_string(), range == Some(false), set("color_range", Some(json!("partial")))),
                ("Full (0–255)".to_string(), range == Some(true), set("color_range", Some(json!("full")))),
            ];
            section = section.child(self.capture_menu(
                "capture-range",
                "Colour range",
                value,
                detail,
                options,
                Some(("capture-range-info", "Blacks look grey, or dark parts crushed? Try the other range.")),
                cx,
            ));
            let space = s["color_space"].as_str().filter(|v| *v == "709" || *v == "601").map(str::to_string);
            let (value, detail) = match space.as_deref() {
                Some("709") => ("BT.709".to_string(), None),
                Some("601") => ("BT.601".to_string(), None),
                _ => ("Auto".to_string(), status.as_ref().and_then(|st| st.matrix).map(str::to_string)),
            };
            let options = vec![
                ("Auto".to_string(), space.is_none(), set("color_space", None)),
                ("BT.709".to_string(), space.as_deref() == Some("709"), set("color_space", Some(json!("709")))),
                ("BT.601".to_string(), space.as_deref() == Some("601"), set("color_space", Some(json!("601")))),
            ];
            section = section.child(self.capture_menu(
                "capture-space",
                "Colour space",
                value,
                detail,
                options,
                Some((
                    "capture-space-info",
                    "Colours a little off? Try the other one. HD sources are almost always BT.709.",
                )),
                cx,
            ));
        }

        if camera {
            section = section.children(self.deinterlace_rows(id, &s, cx));
        }

        section = section.child(self.capture_status_line(id, camera, cx));

        if camera {
            let on = s["buffering"].as_bool().unwrap_or(false);
            section = section.child(self.capture_switch(
                "capture-buffering",
                "Buffering",
                Some(("capture-buffering-info", "Evens out uneven frames for smooth recordings. Adds a little delay.")),
                on,
                set("buffering", if on { None } else { Some(json!(true)) }),
                cx,
            ));
        } else {
            let pointer = s["cursor"].as_bool().unwrap_or(true);
            section = section.child(self.capture_switch(
                "capture-pointer",
                "Show pointer",
                None,
                pointer,
                set("cursor", Some(json!(!pointer))),
                cx,
            ));
            // a whole display: Lightair's own windows in it or not (in, for a tutorial on Lightair)
            if s["mode"].as_i64().unwrap_or(kinds::DISPLAY) == kinds::DISPLAY {
                let shows_lightair = !s["hide_obs"].as_bool().unwrap_or(false);
                section = section.child(self.capture_switch(
                    "source-show-lightair",
                    "Show Lightair's windows",
                    Some((
                        "source-show-lightair-info",
                        "On to show Lightair itself (a tutorial on Lightair). Off keeps its windows out of the picture.",
                    )),
                    shows_lightair,
                    set("hide_obs", Some(json!(shows_lightair))),
                    cx,
                ));
                // what the picture leaves out (macOS: the capture filter does it)
                #[cfg(target_os = "macos")]
                {
                    let mut rows = vec![
                        (
                            "capture-hide-icons",
                            "Hide desktop icons",
                            "hide_icons",
                            Some(("capture-hide-icons-info", "Leaves the icons on the desktop out of the picture. The wallpaper shows instead.")),
                        ),
                        (
                            "capture-hide-menubar",
                            "Hide menu bar",
                            "hide_menubar",
                            Some(("capture-hide-menubar-info", "Leaves the menu bar out of the picture. The wallpaper shows in that strip.")),
                        ),
                    ];
                    if lightair_capture::screen::notch(s["display"].as_str().unwrap_or("")) > 0.0 {
                        rows.push((
                            "capture-hide-notch",
                            "Hide notch area",
                            "hide_notch",
                            Some((
                                "capture-hide-notch-info",
                                "Starts the picture just below the notch, so the notch never appears in the recording. The picture is a little shorter.",
                            )),
                        ));
                    }
                    for (row_id, label, key, info) in rows {
                        let on = s[key].as_bool().unwrap_or(false);
                        section = section.child(self.capture_switch(
                            row_id,
                            label,
                            info,
                            on,
                            set(key, if on { None } else { Some(json!(true)) }),
                            cx,
                        ));
                    }
                }
            }
        }
        Some(section.into_any_element())
    }
}

fn source_icon(kind: &str, settings: &Value) -> &'static str {
    match kind {
        kinds::SCREEN => match settings["mode"].as_i64().unwrap_or(kinds::DISPLAY) {
            kinds::WINDOW => "app-window",
            kinds::GAME => "gamepad-2",
            kinds::APP => "layout-grid",
            _ => "monitor",
        },
        _ => ui::source_icon(kind),
    }
}

#[cfg(test)]
mod tests {
    use super::{any_game, choices, merged};
    use lightair_model::{Id, Source, kinds};
    use serde_json::{Value, json};

    fn screen(settings: Value) -> Source {
        Source { id: Id::new(), name: "Game".into(), kind: kinds::SCREEN.into(), settings, effects: vec![] }
    }

    /// A game source's picker starts with "Any full-screen application" (no game chosen); a
    /// window, display or app capture's doesn't.
    #[test]
    fn a_game_can_be_any_full_screen_application() {
        let game = screen(json!({ "mode": kinds::GAME, "window": "Game:UnityWndClass:game.exe" }));
        let any = any_game(&game, "").expect("offered to a game source");
        assert_eq!(
            (any.title.as_str(), any.group.as_str(), &any.value),
            ("Any full-screen application", "Any", &Value::Null)
        );
        for mode in [kinds::WINDOW, kinds::DISPLAY, kinds::APP] {
            assert!(any_game(&screen(json!({ "mode": mode })), "").is_none(), "mode {mode}");
        }
        assert!(any_game(&screen(json!({})), "").is_none(), "a screen source with no mode is a display");
        let camera = Source { kind: kinds::CAMERA.into(), ..screen(json!({ "mode": kinds::GAME })) };
        assert!(any_game(&camera, "").is_none(), "only screen captures have games");
    }

    /// The search keeps it when it matches its title (the query is lowercase), not otherwise.
    #[test]
    fn any_full_screen_application_follows_the_search() {
        let game = screen(json!({ "mode": kinds::GAME }));
        for query in ["any", "full-screen", "application", "any full-screen application"] {
            assert!(any_game(&game, query).is_some(), "{query}");
        }
        for query in ["game.exe", "fullscreen", "any game"] {
            assert!(any_game(&game, query).is_none(), "{query}");
        }
    }

    /// Choosing it clears the chosen game (the window `null`), which is what it's shown chosen
    /// for; the source's other settings stay.
    #[test]
    fn choosing_any_full_screen_application_clears_the_game() {
        let settings = json!({ "mode": kinds::GAME, "window": "Game:UnityWndClass:game.exe", "capture_cursor": true });
        let any = any_game(&screen(settings.clone()), "").unwrap();
        let chosen = merged(&settings, "window", any.value.clone());
        assert_eq!(chosen, json!({ "mode": kinds::GAME, "window": null, "capture_cursor": true }));
        assert_eq!(chosen["window"], any.value, "shown as the choice made");
        // and with none chosen yet, it's the one shown chosen
        assert_eq!(json!({ "mode": kinds::GAME })["window"], any.value);
    }

    #[test]
    fn labels_become_titles() {
        let windows = [
            ("[Claude] Claude".to_string(), json!(1)),
            ("[Dock] Dock".to_string(), json!(2)),
            ("[Lightair] Lightair".to_string(), json!(3)),
            ("[Notes] Shopping list".to_string(), json!(4)),
            (" ".to_string(), json!(0)),
        ];
        // (the platform says which to hide, by owner: here, the Dock's and Lightair's)
        let c = choices("window", &windows, |v| *v == json!(2) || *v == json!(3));
        let titles: Vec<_> = c.iter().map(|c| (c.group.as_str(), c.title.as_str())).collect();
        assert_eq!(
            titles,
            [("Claude", "Claude"), ("Notes", "Shopping list")],
            "system windows and Lightair are hidden"
        );
        let displays = [("Built-in Retina Display: 3024x1964 @ 0,0".to_string(), json!("uuid"))];
        let d = &choices("display", &displays, |_| false)[0];
        assert_eq!((d.title.as_str(), d.detail.as_str()), ("Built-in Retina Display", "3024 × 1964"));

        // Windows's window_capture labels
        let windows = [("[chrome.exe]: Lightair docs".to_string(), json!("a:b:chrome.exe"))];
        let c = &choices("window", &windows, |_| false)[0];
        assert_eq!((c.group.as_str(), c.title.as_str()), ("chrome.exe", "Lightair docs"));
        let a = &choices("app", &windows, |_| false)[0];
        assert_eq!((a.title.as_str(), a.detail.as_str()), ("chrome", "Lightair docs"));
    }
}
