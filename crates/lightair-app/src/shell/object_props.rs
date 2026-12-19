//! Inspector sections for what a object shows (docs/07-scenes-objects-canvas.md): media
//! transport, text content and style, colour. Content edits are source settings changes, so
//! they're undoable and apply wherever the source appears.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::input::{Editor, EditorState, Input as TextInput, InputEvent, InputState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Colour, Command, Id, Source};
use lightair_host::media::{MediaAction, MediaState, MediaStatus};
use lightair_host::timers::{TIMER_KIND, TimerAction, TimerStatus};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::tok;

/// The text field for the selected text object.
pub(super) struct TextEdit {
    source: Id,
    state: Entity<InputState>,
    _events: Subscription,
}

/// The custom CSS editor for the selected web page.
pub(super) struct CssEdit {
    pub(super) source: Id,
    pub(super) state: Entity<EditorState>,
    /// Counts keystrokes, so only the last one's pause keeps the CSS.
    typed: u64,
    _events: Subscription,
}

/// One-click additions to a web page's custom CSS.
const CSS_SNIPPETS: &[(&str, &str, &str)] = &[
    ("Transparent background", "Shows the scene through the page", "html, body { background: transparent !important; }"),
    ("Hide scrollbars", "No scrollbars, the page still scrolls", "html, body { overflow: hidden !important; }\n::-webkit-scrollbar { display: none; }"),
];

/// Inspector state for content sections.
#[derive(Default)]
pub(super) struct ObjectProps {
    text: Option<TextEdit>,
    media: Option<(Id, MediaStatus)>,
    /// The media object's playlist place: (position from 1, how many, the file).
    playlist: Option<(Id, (usize, usize, String))>,
    /// The effect whose controls are shown.
    pub(super) open_effect: Option<Id>,
    timer: Option<(Id, TimerStatus)>,
    /// The timer or media object whose status is asked for (`poll_object_status`), and which
    /// asking it is (a new one each time the selection changes, so the last one stops).
    polled: Option<Id>,
    polling: u64,
    /// The address field for the selected web page.
    web: Option<TextEdit>,
    /// Its custom CSS (a widget's too).
    pub(super) web_css: Option<CssEdit>,
    /// The selected widget's settings.
    pub(super) widget: Option<super::widget_props::WidgetEdit>,
    /// The selected avatar's expression search (shown past 12 expressions).
    pub(super) expression_search: Option<(Id, Entity<InputState>, Subscription)>,
    /// The selected widget, parsed (`widget_props::parsed`).
    pub(super) widget_parsed: std::cell::RefCell<Option<std::rc::Rc<super::widget_props::Parsed>>>,
}

pub(super) fn is_text(kind: &str) -> bool {
    kind.starts_with("text_ft2_source") || kind.starts_with("text_gdiplus")
}
pub(super) fn is_colour(kind: &str) -> bool {
    kind.starts_with("color_source")
}
pub(super) fn is_web(kind: &str) -> bool {
    kind == lightair_host::web::KIND
}
/// An address as typed, made loadable: without a scheme it gets https://.
pub(super) fn web_address(typed: &str) -> String {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains("://") || typed.starts_with("data:") || typed.starts_with("about:") {
        typed.to_string()
    } else {
        format!("https://{typed}")
    }
}
/// The audio inputs this computer has (for a track's device and channels), kept for drawing.
static INPUT_DEVICES: crate::slow::Slow<Vec<lightair_host::devices::DeviceInfo>> =
    crate::slow::Slow::new(Duration::from_secs(5), |_| lightair_host::devices::input_devices());

/// Whether NDI's runtime is installed (looking for it reads the disk), kept for drawing.
pub(super) static NDI_AVAILABLE: crate::slow::Slow<bool> =
    crate::slow::Slow::new(Duration::from_secs(2), |_| lightair_host::ndi::available());

/// The NDI sources on the network now, kept for drawing.
static NDI_SOURCES: crate::slow::Slow<Vec<String>> =
    crate::slow::Slow::new(Duration::from_secs(1), |_| lightair_host::ndi::sources());

pub(super) fn is_media(kind: &str) -> bool {
    kind == "ffmpeg_source" || kind == "vlc_source"
}


/// Swatches offered for text and colour objects (RGB).
pub(super) const PALETTE: &[u32] = &[0xFFFFFF, 0x0B0B0F, 0xFF4A3B, 0xFFB020, 0x2BD67B, 0x3B82F6, 0x8B5CF6, 0xF472B6];

/// `settings` with `key` set (a merged copy: the engine updates the source from the whole object).
fn with(settings: &Value, key: &str, value: Value) -> Value {
    let mut s = settings.clone();
    if !s.is_object() {
        s = json!({});
    }
    s[key] = value;
    s
}

fn clock(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

impl StudioWindow {
    /// Keeps the text field and the media status in step with the selection. Called from render.
    pub(super) fn sync_object_props(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let source = studio
            .selected_scene
            .and_then(|s| workspace.scene(s))
            .and_then(|s| studio.selected_object.and_then(|l| s.object(l)))
            .and_then(|l| l.source.and_then(|i| workspace.sources.get(&i)))
            .cloned();
        let engine = studio.engine().clone();

        // Text field: one per selected text source; refreshed when the text changes elsewhere
        // (undo) and the field isn't being typed in.
        match source.as_ref().filter(|i| is_text(&i.kind)) {
            Some(i) => {
                let text = i.settings["text"].as_str().unwrap_or("").to_string();
                let same = self.props.text.as_ref().is_some_and(|t| t.source == i.id);
                if !same {
                    let state = cx.new(|cx| InputState::new(window, cx));
                    let id = i.id;
                    let events = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, _, cx| {
                        if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            let value = state.read(cx).value().to_string();
                            this.set_text(id, value, cx);
                        }
                    });
                    self.props.text = Some(TextEdit { source: i.id, state, _events: events });
                }
                let t = self.props.text.as_ref().unwrap();
                let focused = t.state.read(cx).focus_handle(cx).is_focused(window);
                if !focused && t.state.read(cx).value() != text.as_str() {
                    t.state.update(cx, |s, cx| s.set_value(text, window, cx));
                }
            }
            None => self.props.text = None,
        }

        // An avatar's expression search: filters as it's typed.
        match source.as_ref().filter(|i| i.kind == super::avatar_props::KIND) {
            Some(i) if !self.props.expression_search.as_ref().is_some_and(|(s, _, _)| *s == i.id) => {
                let state = cx.new(|cx| InputState::new(window, cx).placeholder("Search expressions"));
                let events = cx.subscribe_in(&state, window, |_, _, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                });
                self.props.expression_search = Some((i.id, state, events));
            }
            Some(_) => {}
            None => self.props.expression_search = None,
        }

        // Web page address: the same, applied on Enter or when the field loses focus.
        match source.as_ref().filter(|i| is_web(&i.kind)) {
            Some(i) => {
                let url = i.settings["url"].as_str().unwrap_or("").to_string();
                if !self.props.web.as_ref().is_some_and(|t| t.source == i.id) {
                    let state = cx.new(|cx| InputState::new(window, cx).placeholder("https://…"));
                    let id = i.id;
                    let events = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, _, cx| {
                        if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            let value = state.read(cx).value().to_string();
                            this.set_web_url(id, value, cx);
                        }
                    });
                    self.props.web = Some(TextEdit { source: i.id, state, _events: events });
                }
                let t = self.props.web.as_ref().unwrap();
                let focused = t.state.read(cx).focus_handle(cx).is_focused(window);
                if !focused && t.state.read(cx).value() != url.as_str() {
                    t.state.update(cx, |s, cx| s.set_value(url, window, cx));
                }
            }
            None => self.props.web = None,
        }

        // Its custom CSS: the page restyles as it's typed; kept (undoably) when the field is
        // left, or when the Inspector moves on without it being left (what was typed stays).
        let shown = source.as_ref().filter(|i| is_web(&i.kind)).map(|i| i.id);
        if let Some(old) = self.props.web_css.as_ref().filter(|t| Some(t.source) != shown) {
            let (id, css) = (old.source, old.state.read(cx).value().to_string());
            self.set_web_css(id, css, cx);
        }
        match source.as_ref().filter(|i| is_web(&i.kind)) {
            Some(i) => {
                let css = i.settings["css"].as_str().unwrap_or("").to_string();
                if !self.props.web_css.as_ref().is_some_and(|t| t.source == i.id) {
                    let state = cx.new(|cx| {
                        EditorState::new(window, cx)
                            .language("css")
                            .line_number(false)
                            .placeholder("Type CSS to restyle this page")
                            .default_value(css.clone())
                    });
                    let id = i.id;
                    let events = cx.subscribe_in(&state, window, move |this, state, ev: &InputEvent, _, cx| match ev {
                        InputEvent::Change => {
                            let css = state.read(cx).value().to_string();
                            this.studio.read(cx).engine().post(move |s| s.reconciler.web_restyle(id, css));
                            // kept once typing pauses too (leaving the field isn't always seen:
                            // a field scrolled away, another window taking the focus)
                            let Some(edit) = this.props.web_css.as_mut().filter(|t| t.source == id) else { return };
                            edit.typed += 1;
                            let n = edit.typed;
                            cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(Duration::from_millis(600)).await;
                                let _ = this.update(cx, |this, cx| {
                                    let Some(edit) = this.props.web_css.as_ref().filter(|t| t.source == id && t.typed == n) else { return };
                                    let css = edit.state.read(cx).value().to_string();
                                    this.set_web_css(id, css, cx);
                                });
                            })
                            .detach();
                        }
                        InputEvent::Blur => {
                            let css = state.read(cx).value().to_string();
                            this.set_web_css(id, css, cx);
                        }
                        _ => {}
                    });
                    self.props.web_css = Some(CssEdit { source: i.id, state, typed: 0, _events: events });
                }
                let t = self.props.web_css.as_ref().unwrap();
                let focused = t.state.read(cx).focus_handle(cx).is_focused(window);
                if !focused && t.state.read(cx).value() != css.as_str() {
                    t.state.update(cx, |s, cx| s.set_value(css, window, cx));
                }
            }
            None => self.props.web_css = None,
        }

        // colour controls: the text's, the colour object's (widgets' are synced with them)
        if let Some(i) = source.as_ref().filter(|i| is_text(&i.kind) || i.kind == TIMER_KIND || is_colour(&i.kind)) {
            let (key, keys): (&str, &'static [&'static str]) = if is_colour(&i.kind) { ("object-colour", &["color"]) } else { ("text-colour", &["color1", "color2"]) };
            let current = super::colour_field::of_colour(Colour::get(&i.settings, keys[0], Colour::WHITE));
            let id = i.id;
            let apply: super::colour_field::Apply = std::rc::Rc::new(move |this: &mut StudioWindow, c, cx| {
                let workspace = this.studio.read(cx).workspace().clone();
                let Some(src) = workspace.sources.get(&id) else { return };
                let v = super::colour_field::colour(c).value();
                if keys.iter().all(|k| src.settings[*k] == v) {
                    return;
                }
                let mut s = src.settings.clone();
                for k in keys {
                    s = with(&s, k, v.clone());
                }
                this.exec(Command::SetSourceSettings { source: id, settings: s }, cx);
            });
            self.sync_colour(key, current, apply, window, cx);
        }
        self.sync_widget_props(source.as_deref(), window, cx);
        self.keep_synced_colours();

        // Timer and media status: asked for while one is selected.
        let polled = source.as_ref().filter(|i| i.kind == TIMER_KIND || is_media(&i.kind)).map(|i| (i.id, i.kind == TIMER_KIND));
        if polled.map(|(id, _)| id) != self.props.polled {
            self.props.polled = polled.map(|(id, _)| id);
            self.props.polling += 1;
            if source.as_ref().is_none_or(|i| i.kind != TIMER_KIND) {
                self.props.timer = None;
            }
            if source.as_ref().is_none_or(|i| !is_media(&i.kind)) {
                self.props.media = None;
            }
            if let Some((id, timer)) = polled {
                self.poll_object_status(id, timer, self.props.polling, engine, cx);
            }
        }
    }

    /// Asks the engine for a timer's or media object's status (without waiting: the engine may
    /// be busy), again and again until the selection changes: a few times a second while a video
    /// plays, twice a second otherwise.
    fn poll_object_status(&mut self, id: Id, timer: bool, n: u64, engine: std::sync::Arc<lightair_host::Engine>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let (tx, rx) = futures_channel::oneshot::channel();
                engine.post(move |s| {
                    let answer = if timer {
                        (s.reconciler.timer_status(id), None, None)
                    } else {
                        (None, s.reconciler.media_status(id), s.reconciler.playlist_now(id))
                    };
                    let _ = tx.send(answer);
                });
                let Ok((t, media, playlist)) = rx.await else { break };
                let ticking = this.update(cx, |this, cx| {
                    (this.props.polling == n).then(|| {
                        this.object_status(id, timer, t, media, playlist, cx);
                        this.ticking_now()
                    })
                });
                let Ok(Some(ticking)) = ticking else { break };
                cx.background_executor().timer(Duration::from_millis(if ticking { 200 } else { 500 })).await;
            }
        })
        .detach();
    }

    /// A status the engine gave: kept, and drawn again when what the Inspector shows changed (a
    /// playing video's time moves at the shell's pace, `ticking_now`).
    fn object_status(
        &mut self,
        id: Id,
        timer: bool,
        t: Option<TimerStatus>,
        media: Option<MediaStatus>,
        playlist: Option<(usize, usize, String)>,
        cx: &mut Context<Self>,
    ) {
        let changed = if timer {
            let shown = |s: Option<&(Id, TimerStatus)>| s.map(|(i, s)| (*i, s.running, s.ended));
            let changed = shown(self.props.timer.as_ref()) != shown(t.map(|s| (id, s)).as_ref());
            self.props.timer = t.map(|s| (id, s));
            changed
        } else {
            let playing = |s: &MediaStatus| matches!(s.state, MediaState::Playing | MediaState::Opening | MediaState::Buffering);
            let changed = match (&self.props.media, &media) {
                (Some((i, a)), Some(b)) if *i == id => {
                    a.state != b.state || a.duration_ms != b.duration_ms || (a.time_ms != b.time_ms && !playing(b))
                }
                (None, None) => false,
                _ => true,
            };
            let playlist = playlist.map(|p| (id, p));
            let changed = changed || self.props.playlist != playlist;
            self.props.media = media.map(|s| (id, s));
            self.props.playlist = playlist;
            changed
        };
        if changed {
            cx.notify();
        }
    }

    /// Whether the selected media object plays now: its time and progress move by themselves,
    /// so the shell redraws the Inspector at a pace meanwhile. (A timer's Inspector shows only
    /// whether it runs, drawn again when that changes.)
    pub(super) fn ticking_now(&self) -> bool {
        self.props.media.as_ref().is_some_and(|(id, s)| {
            Some(*id) == self.props.polled
                && matches!(s.state, MediaState::Playing | MediaState::Opening | MediaState::Buffering)
        })
    }

    pub(super) fn set_text(&mut self, source: Id, text: String, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(i) = workspace.sources.get(&source) else { return };
        if i.settings["text"].as_str() == Some(text.as_str()) {
            return;
        }
        self.exec(Command::SetSourceSettings { source, settings: with(&i.settings, "text", json!(text)) }, cx);
    }

    fn set_web_url(&mut self, source: Id, typed: String, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(i) = workspace.sources.get(&source) else { return };
        let url = web_address(&typed);
        if url.is_empty() || i.settings["url"].as_str() == Some(url.as_str()) {
            return;
        }
        self.exec(Command::SetSourceSettings { source, settings: with(&i.settings, "url", json!(url)) }, cx);
    }

    pub(super) fn set_web_css(&mut self, source: Id, css: String, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(i) = workspace.sources.get(&source) else { return };
        if i.settings["css"].as_str().unwrap_or("") == css {
            return;
        }
        self.exec(Command::SetSourceSettings { source, settings: with(&i.settings, "css", json!(css)) }, cx);
    }

    /// Takes the `i`th file out of a media object's playlist.
    fn remove_playlist_file(&mut self, source: Id, i: usize, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(src) = workspace.sources.get(&source) else { return };
        let mut rest: Vec<Value> = lightair_host::playlists::files(&src.settings).into_iter().map(|x| json!(x)).collect();
        if i >= rest.len() {
            return;
        }
        rest.remove(i);
        self.exec(Command::SetSourceSettings { source, settings: with(&src.settings, "playlist", json!(rest)) }, cx);
    }

    fn media(&self, source: Id, action: MediaAction, cx: &mut Context<Self>) {
        self.studio.read(cx).engine().post(move |s| s.reconciler.media_action(source, action));
    }

    /// The content section for a object's source, if its kind has one.
    pub(super) fn content_section(&self, source: &Source, cx: &mut Context<Self>) -> Option<AnyElement> {
        if source.kind == TIMER_KIND {
            Some(div().child(self.timer_section(source, cx)).child(self.text_section(source, cx)).into_any_element())
        } else if is_text(&source.kind) {
            Some(self.text_section(source, cx).into_any_element())
        } else if is_colour(&source.kind) {
            Some(self.colour_section(source, cx).into_any_element())
        } else if lightair_host::network_stream::is_network(source) {
            Some(self.network_section(source, cx))
        } else if is_media(&source.kind) {
            Some(self.media_section(source, cx).into_any_element())
        } else if is_web(&source.kind) && source.settings.get("widget").is_some() {
            self.widget_section(source, cx)
        } else if is_web(&source.kind) {
            Some(self.web_section(source, cx).into_any_element())
        } else if source.kind == super::phone_camera::KIND {
            Some(self.phone_camera_section(source, cx))
        } else if source.kind == super::guests::KIND {
            Some(self.guest_section(source, cx))
        } else if source.kind == lightair_host::ndi::KIND {
            Some(self.ndi_section(source, cx).into_any_element())
        } else {
            None
        }
    }

    fn text_section(&self, source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        // the system's own faces (what every Mac, or every Windows PC, has)
        #[cfg(not(windows))]
        const FONTS: &[&str] = &[
            "Helvetica Neue",
            "Avenir Next",
            "Futura",
            "Gill Sans",
            "Georgia",
            "Didot",
            "Menlo",
            "Impact",
            "Marker Felt",
        ];
        #[cfg(windows)]
        const FONTS: &[&str] = &[
            "Segoe UI",
            "Arial",
            "Bahnschrift",
            "Calibri",
            "Georgia",
            "Trebuchet MS",
            "Consolas",
            "Impact",
            "Segoe Print",
        ];
        let (id, settings) = (source.id, source.settings.clone());
        let font = if settings["font"].is_object() {
            settings["font"].clone()
        } else {
            json!({"face": crate::ui::TEXT_FACE, "size": 128, "flags": 0})
        };
        let size = font["size"].as_i64().unwrap_or(128);
        let face = font["face"].as_str().unwrap_or(crate::ui::TEXT_FACE).to_string();
        let flags = font["flags"].as_i64().unwrap_or(0);
        let set_font = {
            let (settings, font) = (settings.clone(), font.clone());
            move |key: &str, value: Value| {
                let mut f = font.clone();
                f[key] = value;
                Command::SetSourceSettings { source: id, settings: with(&settings, "font", f) }
            }
        };
        let next_face = FONTS[(FONTS.iter().position(|f| *f == face).map_or(0, |i| i + 1)) % FONTS.len()];
        let cycle_face = set_font("face", json!(next_face));
        let (smaller, bigger) =
            (set_font("size", json!((size - 8).clamp(8, 1024))), set_font("size", json!((size + 8).clamp(8, 1024))));

        // Style toggles: bold and italic are font flags (1, 2); outline and shadow are settings.
        let mut toggles = div().flex().gap_0p5().p_0p5().rounded(px(6.)).bg(tok::bg_raised());
        let toggle = |i: usize, label: &'static str, on: bool, cmd: Command, cx: &mut Context<Self>| {
            div()
                .id(("text-toggle", i))
                .flex_1()
                .text_center()
                .py_1()
                .rounded(px(4.))
                .text_size(px(11.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                .when(!on, |d| d.text_color(tok::text_tertiary()))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx)))
        };
        for (i, (label, bit)) in [("Bold", 1i64), ("Italic", 2)].into_iter().enumerate() {
            toggles = toggles.child(toggle(i, label, flags & bit != 0, set_font("flags", json!(flags ^ bit)), cx));
        }
        for (i, (label, key)) in [("Outline", "outline"), ("Shadow", "drop_shadow")].into_iter().enumerate() {
            let on = settings[key].as_bool().unwrap_or(false);
            let cmd = Command::SetSourceSettings { source: id, settings: with(&settings, key, json!(!on)) };
            toggles = toggles.child(toggle(2 + i, label, on, cmd, cx));
        }

        let font_chip = div()
            .id("text-font")
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .px_2()
            .rounded(px(6.))
            .bg(tok::bg_raised())
            .cursor_pointer()
            .hover(|d| d.bg(tok::bg_selected()))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(face))
            .child(crate::ui::icon("chevrons-up-down").size(px(12.)).text_color(tok::text_tertiary()))
            .on_click(cx.listener(move |this, _, _, cx| this.exec(cycle_face.clone(), cx)));
        self.section("Text", None, cx)
            .when_some(self.props.text.as_ref().filter(|t| t.source == source.id), |d, t| {
                d.child(TextInput::new(&t.state).small())
            })
            .child(div().grid().grid_cols(2).gap_1().child(font_chip).child(self.field(
                "text-size",
                "Aa",
                size.to_string(),
                smaller,
                bigger,
                cx,
            )))
            .child(toggles)
            .child(self.colour_field("text-colour", cx))
    }

    fn timer_section(&self, source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        let id = source.id;
        let settings = source.settings.clone();
        let mode = settings["mode"].as_str().unwrap_or("countdown").to_string();
        let seconds = settings["seconds"].as_i64().unwrap_or(300);
        let status = self.props.timer.as_ref().filter(|(i, _)| *i == id).map(|(_, s)| *s);
        let running = status.is_some_and(|s| s.running);
        let set = move |key: &str, value: Value| Command::SetSourceSettings {
            source: id,
            settings: with(&settings, key, value),
        };
        let modes = self.segmented(
            "timer-mode",
            [("countdown", "Countdown"), ("stopwatch", "Stopwatch"), ("clock", "Clock")]
                .into_iter()
                .map(|(value, label)| (label, set("mode", json!(value)), mode == value))
                .collect(),
            cx,
        );
        let action = move |a: TimerAction| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.studio.read(cx).engine().post(move |s| s.reconciler.timer_action(id, a));
                this.props.timer = None;
                cx.notify();
            }
        };
        let mut col = self.section("Timer", None, cx).child(modes);
        if mode == "countdown" {
            let (shorter, longer) =
                (set("seconds", json!((seconds - 60).max(10))), set("seconds", json!(seconds + 60)));
            // Then: which scene to go to when it ends (click to cycle).
            let workspace = self.studio.read(cx).workspace().clone();
            let end = source.settings["end_scene"].as_str().map(str::to_string);
            let current = workspace.scenes.iter().position(|sc| Some(sc.id.to_string()) == end);
            let next = match current {
                None => workspace.scenes.first().map(|sc| json!(sc.id.to_string())),
                Some(i) => workspace.scenes.get(i + 1).map(|sc| json!(sc.id.to_string())),
            }
            .unwrap_or(Value::Null);
            let then = current.map_or("Stay".to_string(), |i| format!("→ {}", workspace.scenes[i].name));
            let cycle = set("end_scene", next);
            col = col.child(
                div()
                    .grid()
                    .grid_cols(2)
                    .gap_1()
                    .child(self.field(
                        "timer-length",
                        "⏱",
                        format!("{}:{:02}", seconds / 60, seconds % 60),
                        shorter,
                        longer,
                        cx,
                    ))
                    .child(
                        div()
                            .id("timer-end")
                            .flex()
                            .items_center()
                            .gap_1()
                            .h(px(30.))
                            .px_2()
                            .rounded(px(6.))
                            .bg(tok::bg_raised())
                            .cursor_pointer()
                            .hover(|d| d.bg(tok::bg_selected()))
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("When it ends (click to change)")
                                    .build(w, cx)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(then),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(cycle.clone(), cx))),
                    ),
            );
        }
        if mode == "clock" {
            let secs = source.settings["show_seconds"].as_bool().unwrap_or(false);
            col = col.child(self.segmented(
                "clock-seconds",
                vec![
                    ("12:30", set("show_seconds", json!(false)), !secs),
                    ("12:30:45", set("show_seconds", json!(true)), secs),
                ],
                cx,
            ));
        } else {
            let icon_button = |id: &'static str, icon: &'static str, tip: &'static str| {
                crate::ui::icon_button(id, icon, tok::text_secondary())
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
            };
            col = col.child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        icon_button(
                            "timer-run",
                            if running { "pause" } else { "play" },
                            if running { "Pause" } else { "Start" },
                        )
                        .on_click(cx.listener(action(if running {
                            TimerAction::Pause
                        } else {
                            TimerAction::Start
                        }))),
                    )
                    .child(
                        icon_button("timer-reset", "rotate-ccw", "Reset")
                            .on_click(cx.listener(action(TimerAction::Reset))),
                    )
                    .child(
                        icon_button("timer-add", "plus", "Add a minute")
                            .on_click(cx.listener(action(TimerAction::Add(60)))),
                    ),
            );
        }
        col
    }

    /// Which of an interface's channels a track takes: all, one (mono) or a pair (stereo).
    fn track_channels(
        &self,
        workspace: &lightair_model::Workspace,
        track: &lightair_model::Track,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use lightair_model::TrackChannels;
        let source = workspace.sources.get(&track.source)?;
        if source.kind != lightair_host::devices::DEVICE_KIND {
            return None;
        }
        let device = source.settings["device"].as_str().unwrap_or("").to_string();
        let devices = INPUT_DEVICES.get();
        let channels = devices
            .iter()
            .find(|d| if lightair_host::devices::is_system_default(&device) { d.default } else { d.id == device || d.name == device })
            .map_or(2, |d| d.channels);
        let shown = crate::slow::DEVICE_NAME.get(&device).unwrap_or_else(|| crate::mixer::SYSTEM_DEFAULT.to_string());
        // the device: the system default, or any source the Mac has
        let picker = {
            let me = cx.entity().downgrade();
            let (source_id, track) = (source.id, track.clone());
            let base = source.settings.clone();
            let current = device.clone();
            Button::new("track-device")
                .label(shown)
                .max_w(px(220.))
                .small()
                .outline()
                .dropdown_menu(move |mut menu, _, _| {
                    let mut choices = vec![(String::new(), crate::mixer::SYSTEM_DEFAULT.to_string())];
                    choices.extend(devices.iter().map(|d| {
                        let n = if d.channels == 1 { "1 input".to_string() } else { format!("{} inputs", d.channels) };
                        (d.id.clone(), format!("{} · {n}", d.name))
                    }));
                    for (value, label) in choices {
                        let (me, track) = (me.clone(), track.clone());
                        let mut settings = base.clone();
                        settings["device"] = serde_json::Value::String(value.clone());
                        let on = value == current;
                        menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(label).checked(on).on_click(
                            move |_, _, cx| {
                                // another device has other channels: start from all of them
                                // the source takes the device's name (System Default for the system's); the
                                // track keeps its own (crate::console::repoint)
                                let name = crate::console::mic_name(&value, &lightair_host::devices::device_name(&value).unwrap_or_default());
                                let t = lightair_model::Track { channels: TrackChannels::All, ..track.clone() };
                                let cmd = Command::Batch {
                                    label: "Change input device".into(),
                                    commands: vec![
                                        Command::SetSourceSettings { source: source_id, settings: settings.clone() },
                                        Command::RenameSource { source: source_id, name },
                                        Command::UpdateTrack { track: t },
                                    ],
                                };
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| this.exec(cmd, cx));
                                }
                            },
                        ));
                    }
                    menu
                })
        };
        let set = |c: TrackChannels| Command::UpdateTrack { track: lightair_model::Track { channels: c, ..track.clone() } };
        let mut options = vec![("All".to_string(), TrackChannels::All)];
        options.extend((0..channels).map(|c| (format!("{}", c + 1), TrackChannels::Mono(c))));
        options.extend((0..channels / 2).map(|p| (format!("{}–{}", p * 2 + 1, p * 2 + 2), TrackChannels::Stereo(p * 2, p * 2 + 1))));
        let mut row = div().flex().flex_wrap().gap_1();
        for (n, (label, c)) in options.into_iter().enumerate() {
            let on = track.channels == c;
            let cmd = set(c);
            row = row.child(
                div()
                    .id(("track-ch", n))
                    .px_2()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
            );
        }
        Some(
            self.section("Input", None, cx)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_size(px(12.)).child("Device"))
                        .child(picker),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .child(if channels == 1 { "1 channel".to_string() } else { format!("{channels} channels") })
                        .when(channels > 1, |d| d.child(crate::ui::info("channels-tip", "All of them, one, or a pair."))),
                )
                .when(channels > 1, |d| d.child(row))
                .into_any_element(),
        )
    }

    /// A mixer track: level, mute, and its effect chain (the mixer strip stays compact).
    pub(super) fn track_inspector(
        &self,
        workspace: &lightair_model::Workspace,
        track: &lightair_model::Track,
        body: Div,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tid = track.id;
        body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().child(crate::ui::icon("audio-lines").size(px(16.)).text_color(tok::text_secondary())))
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().font_weight(FontWeight::SEMIBOLD).child(track.name.clone())),
        )
        .children(workspace.sources.get(&track.source).and_then(|i| self.source_section(&i.clone(), cx)))
        .children(self.track_channels(workspace, track, cx))
        .child(self.track_routing(workspace, track, cx))
        .child({
            let rec = track.record;
            let cmd = Command::UpdateTrack { track: lightair_model::Track { record: !rec, ..track.clone() } };
            div()
                .flex()
                .items_center()
                .justify_between()
                .py_1()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(div().text_size(px(12.)).child("Record to its own file"))
                                .child(crate::ui::info("track-record-tip", "In multitrack recordings")),
                        ),
                )
                .child(super::settings::switch("track-record", rec).on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))))
        })
        .child(self.track_effects_section(track, cx))
        .child(
            div().pt_2().child(
                Button::new("remove-track")
                    .label("Remove track")
                    .small()
                    .danger()
                    .on_click(cx.listener(move |this, _, _, cx| this.exec(Command::RemoveTrack { track: tid }, cx))),
            ),
        )
        .into_any_element()
    }

    /// A web page: its address, its size (the page's layout width, and the frame's), how often it
    /// may repaint, and a reload.
    fn web_section(&self, source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        const SIZES: &[(&str, &str, (i64, i64))] = &[
            ("1080p", "Landscape, 1920×1080", (1920, 1080)),
            ("720p", "Landscape, 1280×720", (1280, 720)),
            ("Vertical", "Portrait, 1080×1920", (1080, 1920)),
            ("Square", "1080×1080", (1080, 1080)),
        ];
        let (id, settings) = (source.id, source.settings.clone());
        let width = settings["width"].as_i64().unwrap_or(1920);
        let height = settings["height"].as_i64().unwrap_or(1080);
        let fps = settings["fps"].as_i64().unwrap_or(30);
        // a browser's zoom steps
        const ZOOMS: &[i64] = &[25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500];
        let zoom = settings["zoom"].as_i64().unwrap_or(100);
        let zoom_out = ZOOMS.iter().rev().copied().find(|z| *z < zoom).unwrap_or(ZOOMS[0]);
        let zoom_in = ZOOMS.iter().copied().find(|z| *z > zoom).unwrap_or(ZOOMS[ZOOMS.len() - 1]);
        let set = |pairs: &[(&str, Value)]| {
            let mut s = settings.clone();
            for (key, value) in pairs {
                s = with(&s, key, value.clone());
            }
            Command::SetSourceSettings { source: id, settings: s }
        };
        let sizes = SIZES
            .iter()
            .map(|(label, _, (w, h))| {
                let page = set(&[("width", json!(w)), ("height", json!(h))]);
                (*label, self.with_web_box(page, (*w, *h), cx), (*w, *h) == (width, height))
            })
            .collect();
        let rates = [30i64, 60]
            .into_iter()
            .map(|r| (if r == 30 { "30 fps" } else { "60 fps" }, set(&[("fps", json!(r))]), fps == r))
            .collect();
        let custom = !SIZES.iter().any(|(_, _, wh)| *wh == (width, height));
        let label = |text: &'static str| div().text_size(px(11.)).text_color(tok::text_tertiary()).child(text);
        self.section(
            "Browser",
            Some(
                crate::ui::icon_button("web-reload", "refresh-cw", tok::text_secondary())
                    .tooltip(crate::ui::tip("Reload the page"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.studio.read(cx).engine().post(move |s| s.reconciler.web_reload(id));
                    }))
                    .into_any_element(),
            ),
            cx,
        )
        .when_some(self.props.web.as_ref().filter(|t| t.source == source.id), |d, t| d.child(TextInput::new(&t.state).small()))
        .child(label("Size"))
        .child(self.segmented("web-size", sizes, cx))
        .when(custom, |d| {
            d.child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!("Custom, {width}×{height}")))
        })
        .child(label("Frame rate"))
        .child(self.segmented("web-fps", rates, cx))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(label("Zoom"))
                .when(zoom != 100, |d| {
                    let reset = set(&[("zoom", json!(100))]);
                    d.child(
                        div()
                            .id("web-zoom-reset")
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .cursor_pointer()
                            .hover(|d| d.text_color(tok::text()))
                            .child("Reset")
                            .on_click(cx.listener(move |this, _, _, cx| this.exec(reset.clone(), cx))),
                    )
                }),
        )
        .child(self.field(
            "web-zoom",
            "",
            format!("{zoom}%"),
            set(&[("zoom", json!(zoom_out))]),
            set(&[("zoom", json!(zoom_in))]),
            cx,
        ))
        .child(label("Custom CSS"))
        .when_some(self.props.web_css.as_ref().filter(|t| t.source == source.id), |d, t| {
            d.child(
                div()
                    .h(px(120.))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(tok::bg_raised())
                    .text_size(px(11.))
                    .child(Editor::new(&t.state).h(px(120.)).bordered(false)),
            )
        })
        .child({
            let css = settings["css"].as_str().unwrap_or("").to_string();
            let mut row = div().flex().flex_wrap().gap_1();
            for (i, (name, tip, snippet)) in CSS_SNIPPETS.iter().enumerate() {
                let added = css.contains(snippet);
                let next = if added {
                    css.replace(snippet, "").trim().to_string()
                } else if css.trim().is_empty() {
                    snippet.to_string()
                } else {
                    format!("{}\n{snippet}", css.trim_end())
                };
                let cmd = set(&[("css", json!(next))]);
                row = row.child(
                    div()
                        .id(("web-css-snippet", i))
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .when(added, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .when(!added, |d| {
                            d.bg(tok::bg_raised()).text_color(tok::text_tertiary()).hover(|d| d.text_color(tok::text_secondary()))
                        })
                        .child(*name)
                        .tooltip(crate::ui::tip(*tip))
                        .on_click(cx.listener(move |this, _, _, cx| this.exec(cmd.clone(), cx))),
                );
            }
            row
        })
    }

    /// `page` (a web page's new size, `w × h`) with the selected object's box resized to match
    /// on the canvas shown, around its centre: the box is the page's window.
    fn with_web_box(&self, page: Command, (w, h): (i64, i64), cx: &mut Context<Self>) -> Command {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace();
        let canvas = self.canvas_id(workspace);
        let layout = studio.selected_scene.and_then(|scene| {
            let sc = workspace.scene(scene)?;
            let object = studio.selected_object?;
            let world = sc.world(object, canvas)?;
            let c = world.crop;
            let (bw, bh) = ((w - (c.left + c.right) as i64).max(16) as f32, (h - (c.top + c.bottom) as i64).max(16) as f32);
            let (cx_, cy_) = (world.x + world.width / 2.0, world.y + world.height / 2.0);
            let resized = lightair_model::Layout { x: cx_ - bw / 2.0, y: cy_ - bh / 2.0, width: bw, height: bh, ..world };
            Some(Command::SetLayout { scene, object, canvas, layout: sc.local(object, canvas, &resized)? })
        });
        match layout {
            Some(layout) => Command::Batch { label: "Resize browser".into(), commands: vec![page, layout] },
            None => page,
        }
    }

    /// An NDI layer: the source it receives and whether it's on the network now, or where to get
    /// NDI when it's missing. Its ⓘ carries NDI's trademark notice.
    fn ndi_section(&self, source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        use lightair_host::ndi;
        let name = source.settings["ndi_name"].as_str().unwrap_or("").to_string();
        let installed = NDI_AVAILABLE.get();
        let (dot, line) = if !installed {
            (tok::warn(), "NDI isn't on this computer".to_string())
        } else if name.is_empty() {
            (tok::text_tertiary(), "No source chosen".to_string())
        } else if NDI_SOURCES.get().contains(&name) {
            (tok::ok(), name)
        } else {
            (tok::warn(), format!("{name} isn't on the network now"))
        };
        let tip = format!("A camera, computer or app sending NDI on your network. {}", ndi::TRADEMARK);
        self.section("NDI", Some(crate::ui::info("ndi-info", tip).into_any_element()), cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
                    .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(line)),
            )
            .when(!installed, |d| {
                d.child(
                    div().child(
                        Button::new("ndi-get-tools")
                            .label("Get NDI Tools")
                            .icon(crate::ui::icon("external-link"))
                            .xsmall()
                            .outline()
                            .on_click(|_, _, cx| cx.open_url(ndi::TOOLS_URL)),
                    ),
                )
            })
    }

    fn colour_section(&self, _source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        self.section("Colour", None, cx).child(self.colour_field("object-colour", cx))
    }

    fn media_section(&self, source: &Source, cx: &mut Context<Self>) -> impl IntoElement {
        let id = source.id;
        let status = self.props.media.as_ref().filter(|(i, _)| *i == id).map(|(_, s)| *s);
        let playing = status
            .is_some_and(|s| matches!(s.state, MediaState::Playing | MediaState::Opening | MediaState::Buffering));
        let looping = source.settings["looping"].as_bool().unwrap_or(false);
        let file = source.settings["local_file"]
            .as_str()
            .and_then(|p| std::path::Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "No file".into());
        let (time, duration) = status.map_or((0, 0), |s| (s.time_ms, s.duration_ms));
        let progress = if duration > 0 { (time as f32 / duration as f32).clamp(0.0, 1.0) } else { 0.0 };
        let state_label = match status.map(|s| s.state) {
            Some(MediaState::Error) => "Couldn't play this file",
            Some(MediaState::Ended) => "Ended",
            Some(MediaState::Stopped) => "Stopped",
            _ => "",
        };
        let loop_settings = with(&source.settings, "looping", json!(!looping));
        let playlist = lightair_host::playlists::files(&source.settings);
        let place = self.props.playlist.as_ref().filter(|(i, _)| *i == id).map(|(_, p)| p.clone());
        let file = match &place {
            Some((at, n, f)) => format!(
                "{at}/{n} · {}",
                std::path::Path::new(f).file_name().map_or(f.clone(), |x| x.to_string_lossy().into_owned())
            ),
            None => file,
        };
        // another computer's picture: where it sends to
        let link = source.settings["link_port"].as_u64().map(|port| {
            let ip = crate::slow::LOCAL_IP.get().unwrap_or_else(|| "this-computer".into());
            format!("Waiting for another computer. On it, send to srt://{ip}:{port} (Lightair: Outputs › Add › custom; OBS: Settings › Stream › Custom).")
        });
        let file = if link.is_some() { "From another computer".to_string() } else { file };
        self.section("Media", None, cx)
            .child(div().min_w_0().truncate().text_color(tok::text_secondary()).child(file))
            .children(link.map(|l| div().text_size(px(11.)).text_color(tok::text_tertiary()).child(l)))
            .child(
                div()
                    .id("media-progress")
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(tok::border())
                    .child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(progress))),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(11.))
                    .font_family(crate::ui::MONO)
                    .text_color(tok::text_tertiary())
                    .child(clock(time))
                    .child(state_label)
                    .child(clock(duration)),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("media-play")
                            .label(if playing { "Pause" } else { "Play" })
                            .small()
                            .outline()
                            .disabled(status.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let action = if playing { MediaAction::Pause } else { MediaAction::Play };
                                this.media(id, action, cx)
                            })),
                    )
                    .child(
                        Button::new("media-restart")
                            .label("Restart")
                            .small()
                            .ghost()
                            .disabled(status.is_none())
                            .on_click(cx.listener(move |this, _, _, cx| this.media(id, MediaAction::Restart, cx))),
                    )
                    .child({
                        let b = Button::new("media-loop").label("Loop").small().on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.exec(Command::SetSourceSettings { source: id, settings: loop_settings.clone() }, cx)
                            },
                        ));
                        if looping { b.primary() } else { b.ghost() }
                    }),
            )
            .child(self.playlist_rows(source, &playlist, place.map(|p| p.0), cx))
    }

    /// A media object's playlist: its files (the one playing marked), adding more, skipping,
    /// shuffling.
    fn playlist_rows(&self, source: &Source, files: &[String], at: Option<usize>, cx: &mut Context<Self>) -> impl IntoElement {
        let id = source.id;
        let settings = source.settings.clone();
        let shuffle = settings["shuffle"].as_bool().unwrap_or(false);
        let mut col = div().flex().flex_col().gap_1().pt_2();
        let head = div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(tok::text_secondary()).child(if files.is_empty() {
                "Playlist".to_string()
            } else {
                format!("Playlist · {} files", files.len())
            }))
            .when(!files.is_empty(), |d| {
                let shuffled = with(&settings, "shuffle", json!(!shuffle));
                d.child(Button::new("pl-prev").icon(crate::ui::icon("skip-back")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                    this.studio.read(cx).engine().post(move |s| s.reconciler.playlist_skip(id, -1));
                })))
                .child(Button::new("pl-next").icon(crate::ui::icon("skip-forward")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                    this.studio.read(cx).engine().post(move |s| s.reconciler.playlist_skip(id, 1));
                })))
                .child({
                    let b = Button::new("pl-shuffle").icon(crate::ui::icon("shuffle")).xsmall().on_click(cx.listener(move |this, _, _, cx| {
                        this.exec(Command::SetSourceSettings { source: id, settings: shuffled.clone() }, cx)
                    }));
                    if shuffle { b.primary() } else { b.ghost() }
                })
            })
            .child(Button::new("pl-add").label("Add files…").xsmall().outline().on_click(cx.listener(move |this, _, window, cx| {
                this.add_playlist_files(id, window, cx)
            })));
        col = col.child(head);
        let playing = at.and_then(|a| a.checked_sub(1));
        for (i, f) in files.iter().enumerate() {
            let name = std::path::Path::new(f).file_name().map_or(f.clone(), |x| x.to_string_lossy().into_owned());
            let on = !settings["shuffle"].as_bool().unwrap_or(false) && playing == Some(i);
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded(px(4.))
                    .when(on, |d| d.bg(tok::bg_selected()))
                    .child(div().w(px(18.)).text_size(px(10.)).font_family(crate::ui::MONO).text_color(tok::text_tertiary()).child(format!("{}", i + 1)))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).child(name))
                    .when_some(lightair_host::media_source::cant_read_input(f).filter(|w| !w.plays()), |d, why| {
                        d.child(
                            div()
                                .id(("pl-cant-read", i))
                                .flex_none()
                                .child(crate::ui::icon("triangle-alert").size(px(12.)).text_color(tok::error()))
                                .tooltip(crate::ui::tip(format!(
                                    "Can't read this file. {}",
                                    crate::cant_read::describe_source(&why).tip
                                ))),
                        )
                    })
                    .child(Button::new(("pl-remove", i)).icon(crate::ui::icon("x")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_playlist_file(id, i, cx)
                    }))),
            );
        }
        col
    }

    fn add_playlist_files(&mut self, source: Id, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let _ = this.update(cx, |this, cx| {
                let workspace = this.studio.read(cx).workspace().clone();
                let Some(src) = workspace.sources.get(&source) else { return };
                let mut files = lightair_host::playlists::files(&src.settings);
                // the file it plays now starts the list
                if files.is_empty()
                    && let Some(f) = src.settings["local_file"].as_str().filter(|f| !f.is_empty())
                {
                    files.push(f.to_string());
                }
                files.extend(paths.iter().map(|p| p.to_string_lossy().into_owned()));
                let mut settings = with(&src.settings, "playlist", json!(files));
                if src.settings.get("looping").is_none() {
                    settings = with(&settings, "looping", json!(true));
                }
                this.exec(Command::SetSourceSettings { source, settings }, cx);
            });
        })
        .detach();
    }
}

pub(super) fn rgb_to_hsla(rgb_value: u32) -> Hsla {
    rgb(rgb_value).into()
}

#[cfg(test)]
mod tests {
    use super::with;
    use serde_json::json;

    #[test]
    fn setting_one_key_keeps_the_others() {
        let s = with(&json!({"text": "a", "font": {"size": 10}}), "text", json!("b"));
        assert_eq!(s, json!({"text": "b", "font": {"size": 10}}));
    }
}
