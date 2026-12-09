//! The Inspector's Source section and its picker: which camera, display, window, app,
//! microphone or file a object shows. Changing it changes the source, so it changes in every scene
//! that uses it.

use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Id, Source, kinds};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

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
                let title = if name.trim().is_empty() { format!("Display {}", out.len() + 1) } else { name.to_string() };
                Choice { title, detail: size, group: String::new(), value: value.clone() }
            }
            "app" => {
                // Windows lists the app's windows: the app is what's shown
                let (app, title) = app_and_title(label);
                let (app, detail) = if app.is_empty() { (title, String::new()) } else { (app, title) };
                if hide(value) {
                    continue;
                }
                Choice { title: app.trim_end_matches(".exe").to_string(), detail, group: String::new(), value: value.clone() }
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
                            list.into_iter().filter(|(_, v)| !lightair_platform::apps::hide_window(&value_text(v))).collect()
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
        let avatar = self.studio.read(cx).workspace().sources.get(&source).is_some_and(|i| i.kind == lightair_host::avatar::KIND);
        let picked = if avatar {
            crate::file_pick::pick(crate::file_pick::AVATAR, cx)
        } else {
            let (tx, rx) = futures_channel::oneshot::channel();
            let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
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
                    .into_any_element(),
            );
        }
        let (title, detail) = self.current_source(source, cx)?;
        let icon = source_icon(&source.kind, &source.settings);
        // a whole display: Lightair's own windows in it or not (in, for a tutorial on Lightair)
        let display = source.kind == kinds::SCREEN && source.settings["mode"].as_i64().unwrap_or(kinds::DISPLAY) == kinds::DISPLAY;
        let shows_lightair = !source.settings["hide_obs"].as_bool().unwrap_or(false);
        let toggle = display.then(|| {
            let mut settings = source.settings.clone();
            settings["hide_obs"] = (shows_lightair).into();
            let cmd = lightair_model::Command::SetSourceSettings { source: id, settings };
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
                        .child(div().text_size(px(12.)).child("Show Lightair's windows"))
                        .child(crate::ui::info("source-show-lightair-info", "On to show Lightair itself (a tutorial on Lightair). Off keeps its windows out of the picture.")),
                )
                .child(super::settings::switch("source-show-lightair", shows_lightair).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
        });
        // a camera's (or a phone's) sound: in the mixer or not (without a track it's silent)
        let sound = (source.kind == kinds::CAMERA).then(|| {
            let track = self.studio.read(cx).workspace().tracks.iter().find(|t| t.source == id).map(|t| t.id);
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
                        .child(crate::ui::info("source-sound-info", "On to hear its sound: an iPhone's or iPad's, or a camera's own microphone. It gets a strip in the mixer.")),
                )
                .child(super::settings::switch("source-sound", track.is_some()).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
        });
        Some(
            self.section("Source", None, cx)
                .child(
                    self.source_chip("source-device", icon, title, detail, "Change")
                        .on_click(cx.listener(move |this, _, window, cx| this.open_source_picker(id, window, cx))),
                )
                .children(toggle)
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
                            d.child(div().min_w_0().truncate().text_size(px(11.)).text_color(tok::text_tertiary()).child(c.detail.clone()))
                        }),
                )
                .when(selected, |d| d.child(ui::icon("check").size(px(14.)).text_color(tok::accent_primary())))
                .on_click(cx.listener(move |this, _, window, cx| {
                    // a microphone takes the device's name (System Default for the system's)
                    let cmd = if crate::console::is_mic(&kind) {
                        let w = this.studio.read(cx).workspace().clone();
                        crate::console::repoint(&w, id, settings.clone(), &crate::console::mic_name(&value_text(&value), &title))
                    } else {
                        Some(Command::SetSourceSettings { source: id, settings: settings.clone() })
                    };
                    if let Some(cmd) = cmd {
                        this.exec(cmd, cx);
                    }
                    this.close_source_picker(window, cx);
                }))
        };

        let mut body = div().id("source-body").flex().flex_col().gap_1().flex_shrink(1.).min_h_0().scroll_y("source-body");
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
                                .child(div().flex_none().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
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
        assert_eq!((any.title.as_str(), any.group.as_str(), &any.value), ("Any full-screen application", "Any", &Value::Null));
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
