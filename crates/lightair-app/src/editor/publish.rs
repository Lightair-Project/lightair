//! Uploading a canvas's export to YouTube (docs/plans/editor-connections.md, 1): a section of
//! the Export sheet (switched on, the title, description, chapters from the markers, the
//! thumbnail, who can watch it, a playlist), kept with the canvas (`Sequence::youtube`); once
//! the file is made it's uploaded to the channel signed in for streaming (Settings ›
//! Connections), in the background, and the Exports panel shows how far it's got and then its
//! link. `lightair_live::upload` speaks to YouTube.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_live::upload::{self as yt, Privacy};
use lightair_render::exporter::{ChapterMode, chapters};
use lightair_render::publish::{Thumbnail, YouTube};
use serde_json::{Value, json};

use super::api::Refusal;
use super::{Done, EditSession};
use crate::ui::{self, tok};

/// What the thumbnail tiles' frames are drawn for: their times and the project's revision.
pub(super) type ThumbKey = (Vec<u64>, u64);

/// The thumbnail tiles' frames: each tile's time and its picture.
pub(super) type Frames = Vec<(u64, Arc<RenderImage>)>;

/// What the upload thread says.
pub(super) enum Event {
    /// The channel's playlists, read (or why not).
    Playlists(Result<Vec<(String, String)>, String>),
    /// How much is sent (0 to 1).
    Sent(f32),
    /// Done: (title, link, privacy), or why not.
    Uploaded(Result<(String, String, String), String>),
    /// The thumbnail tiles' frames, drawn (for the times and revision asked).
    Thumbs(ThumbKey, Frames),
}

/// The upload's place in the Editor: its text fields, the playlists, and the upload running and
/// those done since the Editor opened.
#[derive(Default)]
pub(super) struct YouTubeUi {
    title: Option<Entity<InputState>>,
    description: Option<Entity<TextareaState>>,
    _subs: Vec<Subscription>,
    playlists: Option<Result<Vec<(String, String)>, String>>,
    asked: bool,
    /// The upload running: its title, how far, and its stop.
    pub(super) running: Option<(String, f32, Arc<AtomicBool>)>,
    pub(super) done: Vec<Result<(String, String, String), String>>,
    /// The thumbnail tiles' frames: what they were drawn for (the times, the revision), and them.
    thumbs: Option<(ThumbKey, Frames)>,
    thumbs_asked: Option<ThumbKey>,
}

/// A check run's stand-in for YouTube (the check driver with `LIGHTAIR_CHECK_YOUTUBE`, a local
/// server's address): its API and a token, so the whole upload is checked without an account.
fn check_api() -> Option<(yt::Api, String)> {
    if std::env::var("LIGHTAIR_OPEN").as_deref() != Ok("check-driver") {
        return None;
    }
    let base = std::env::var("LIGHTAIR_CHECK_YOUTUBE").ok()?;
    Some((yt::Api { upload: format!("{base}/upload/youtube/v3"), data: format!("{base}/youtube/v3") }, "fake-token".into()))
}

/// Where uploads go and the token for them.
fn api_and_token() -> Result<(yt::Api, String), String> {
    match check_api() {
        Some(c) => Ok(c),
        None => Ok((yt::Api::default(), yt::token()?)),
    }
}

/// The signed-in channel's name (a kept Keychain read); `None`: not signed in.
fn channel() -> Option<String> {
    if check_api().is_some() {
        return Some("Check channel".into());
    }
    lightair_live::oauth::available("youtube").then(|| crate::sign_in::account_name("youtube")).flatten()
}

fn privacy_of(s: &str) -> Privacy {
    match s {
        "public" => Privacy::Public,
        "unlisted" => Privacy::Unlisted,
        _ => Privacy::Private,
    }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) }
}

impl EditSession {
    /// The canvas's upload settings (its defaults when it has none yet).
    pub(super) fn youtube(&self) -> YouTube {
        self.seq().and_then(|s| s.youtube.clone()).unwrap_or_default()
    }

    fn set_youtube(&mut self, f: impl FnOnce(&mut YouTube), cx: &mut Context<Self>) {
        let mut y = self.youtube();
        f(&mut y);
        if Some(&y) != self.seq().and_then(|s| s.youtube.as_ref()) {
            self.change(|s| s.youtube = Some(y), cx);
        }
    }

    /// The title it goes up with: the one typed, else the export's name.
    fn youtube_title(&self, y: &YouTube) -> String {
        let t = y.title.trim();
        if !t.is_empty() {
            return t.to_string();
        }
        self.project.as_ref().map_or("Untitled".to_string(), |p| p.name.clone())
    }

    /// The chapters the markers give for the export's stretch, as YouTube reads them, or why
    /// YouTube won't show them.
    fn youtube_chapters(&self) -> Result<String, &'static str> {
        let Some(seq) = self.seq() else { return Err("No markers") };
        let list = chapters(seq, self.export_range_pub(), ChapterMode::On);
        if list.is_empty() {
            return Err("Add markers to the timeline to make chapters");
        }
        yt::chapter_lines(&list)
    }

    /// Keeps the title and description fields made (they need the window) and showing what's
    /// kept, unless being typed in.
    pub(super) fn sync_youtube(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.export_panel.is_none() {
            return;
        }
        if self.yt.title.is_none() {
            let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
            let description = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 6).placeholder("Description"));
            let subs = vec![
                cx.subscribe_in(&title, window, |this, input, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let t = input.read(cx).value().trim().chars().take(yt::TITLE_MAX).collect::<String>();
                        this.set_youtube(|y| y.title = t, cx);
                    }
                }),
                cx.subscribe_in(&description, window, |this, input, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Blur) {
                        let t = input.read(cx).value().to_string();
                        this.set_youtube(|y| y.description = t, cx);
                    }
                }),
            ];
            self.yt.title = Some(title);
            self.yt.description = Some(description);
            self.yt._subs = subs;
        }
        let y = self.youtube();
        let want_title = self.youtube_title(&y);
        if let Some(t) = self.yt.title.clone()
            && !t.read(cx).focus_handle(cx).is_focused(window)
            && t.read(cx).value() != want_title.as_str()
        {
            t.update(cx, |s, cx| s.set_value(want_title, window, cx));
        }
        if let Some(d) = self.yt.description.clone()
            && !d.read(cx).focus_handle(cx).is_focused(window)
            && d.read(cx).value() != y.description.as_str()
        {
            d.update(cx, |s, cx| s.set_value(y.description.clone(), window, cx));
        }
        // the thumbnail tiles' frames, drawn small on a thread (again after a change)
        if y.on {
            let key = (self.thumb_times(), self.revision);
            if self.yt.thumbs_asked.as_ref() != Some(&key)
                && let Some(o) = self.owned()
            {
                self.yt.thumbs_asked = Some(key.clone());
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let (w, h) = o.seq.size;
                    let size = (144, (144 * h / w.max(1)).max(2) & !1);
                    let Ok(mut r) = lightair_render::seqrender::SequenceRenderer::new_with(o.view(), Some(size)) else { return };
                    let frames = key.0.iter().filter_map(|t| super::image_of(r.frame(*t), r.out_size()).map(|i| (*t, i))).collect();
                    let _ = tx.send(Done::YouTube(Event::Thumbs(key, frames)));
                });
            }
        }
        // the playlists, read once the section shows
        if y.on && !self.yt.asked && channel().is_some() {
            self.yt.asked = true;
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let r = api_and_token().and_then(|(api, t)| yt::playlists(&api, &t));
                let _ = tx.send(Done::YouTube(Event::Playlists(r)));
            });
        }
    }

    /// The upload thread's news.
    pub(super) fn take_youtube(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Playlists(r) => self.yt.playlists = Some(r),
            Event::Thumbs(key, frames) => self.yt.thumbs = Some((key, frames)),
            Event::Sent(f) => {
                if let Some(run) = &mut self.yt.running {
                    run.1 = f;
                }
            }
            Event::Uploaded(r) => {
                self.yt.running = None;
                self.note = Some(match &r {
                    Ok((title, _, _)) => format!("“{title}” is on YouTube").into(),
                    Err(e) => format!("The upload stopped: {e}").into(),
                });
                self.yt.done.push(r);
            }
        }
        cx.notify();
    }

    /// An export just ended: uploaded when the canvas says so (one canvas exported, not a
    /// batch), the thumbnail drawn first when it's a frame.
    pub(super) fn upload_after_export(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(file)) = self.exports_done.last().cloned() else { return };
        let y = self.youtube();
        if !y.on || self.export_panel.as_ref().is_some_and(|p| p.all) || self.yt.running.is_some() {
            return;
        }
        if channel().is_none() {
            self.note = Some("Not uploaded: sign in to YouTube in Settings › Connections.".into());
            cx.notify();
            return;
        }
        let title = self.youtube_title(&y);
        let mut description = y.description.trim_end().to_string();
        if y.chapters
            && let Ok(lines) = self.youtube_chapters()
        {
            description = if description.is_empty() { lines } else { format!("{description}\n\n{lines}") };
        }
        let meta = yt::Meta { title: title.clone(), description, privacy: privacy_of(&y.privacy), tags: Vec::new() };
        // the thumbnail: a frame of the canvas (drawn on the upload's thread) or a picture
        let frame = match &y.thumbnail {
            Thumbnail::Frame(at) => self.owned().map(|o| (o, *at)),
            _ => None,
        };
        let picture = match &y.thumbnail {
            Thumbnail::File(p) => Some(p.clone()),
            _ => None,
        };
        let playlist = y.playlist.as_ref().map(|p| p.0.clone());
        let privacy = y.privacy.clone();
        let stop = Arc::new(AtomicBool::new(false));
        self.yt.running = Some((title.clone(), 0.0, stop.clone()));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let sent = tx.clone();
            let r = (|| {
                let (api, token) = api_and_token()?;
                let id = yt::upload(&api, &token, &file, &meta, &mut |a, b| {
                    let _ = sent.send(Done::YouTube(Event::Sent(a as f32 / b.max(1) as f32)));
                    !stop.load(Ordering::Relaxed)
                })?;
                // (a thumbnail or playlist that doesn't take doesn't undo the upload)
                let thumb = picture.or_else(|| frame.and_then(|(o, at)| still(&o, at)));
                if let Some(t) = thumb
                    && let Err(e) = yt::set_thumbnail(&api, &token, &id, &t)
                {
                    tracing::warn!(error = %e, "youtube thumbnail");
                }
                if let Some(p) = playlist
                    && let Err(e) = yt::add_to_playlist(&api, &token, &p, &id)
                {
                    tracing::warn!(error = %e, "youtube playlist");
                }
                Ok((title, yt::watch_url(&id), privacy))
            })();
            if let Err(e) = &r {
                tracing::warn!(error = %e, "youtube upload");
            }
            let _ = tx.send(Done::YouTube(Event::Uploaded(r)));
        });
        cx.notify();
    }

    /// The Export sheet's YouTube section.
    pub(super) fn youtube_section(&self, cx: &mut Context<Self>) -> Div {
        let y = self.youtube();
        let row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .min_h(px(30.))
                .child(div().flex_none().w(px(92.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex().flex_1().min_w_0().child(control))
        };
        let top_row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_none()
                .items_start()
                .gap_3()
                .min_h(px(30.))
                .child(div().flex_none().w(px(92.)).pt(px(6.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex().flex_1().min_w_0().child(control))
        };
        let signed = channel();
        let on = y.on && signed.is_some();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .when(signed.is_some(), |d| {
                d.child(ui::switch_small("exp-yt-on", on).on_click(cx.listener(move |this, _, _, cx| {
                    this.set_youtube(|y| y.on = !on, cx);
                })))
                .child(div().text_size(px(12.)).child("YouTube"))
            })
            .children(signed.clone().map(|name| {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(5.))
                    .bg(tok::bg_raised())
                    .text_size(px(11.))
                    .text_color(tok::ok())
                    .child(div().size(px(6.)).rounded_full().bg(tok::ok()))
                    .child(name)
            }))
            .when(signed.is_none(), |d| {
                d.child(
                    Button::new("exp-yt-sign-in")
                        .label("Sign in to YouTube…")
                        .small()
                        .outline()
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::shell::ConnectionsSettings), cx)),
                )
            });
        let mut section = div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_2()
            .mt_2()
            .pt_3()
            .border_t_1()
            .border_color(tok::border())
            .child(row("Upload to", head.into_any_element()));
        if !on {
            return section;
        }
        section = section
            .children(self.yt.title.as_ref().map(|t| row("Title", Input::new(t).small().into_any_element())))
            .children(self.yt.description.as_ref().map(|d| {
                top_row(
                    "Description",
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .child(Textarea::new(d).small())
                        .when(y.chapters, |c| {
                            c.child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("Chapters are added below the description."))
                        })
                        .into_any_element(),
                )
            }));
        // the chapters: the markers', or why YouTube won't show them
        let chapters_el = match self.youtube_chapters() {
            Ok(lines) => {
                let mut list = div().flex().flex_col().gap_0p5();
                for l in lines.lines() {
                    list = list.child(div().text_size(px(11.5)).font_family(ui::MONO).text_color(tok::text_secondary()).truncate().child(l.to_string()));
                }
                list.child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("From the timeline’s markers"))
            }
            Err(why) => div().text_size(px(11.5)).text_color(tok::text_tertiary()).child(why),
        };
        section = section.child(top_row(
            "Chapters",
            div()
                .flex()
                .items_start()
                .gap_2()
                .flex_1()
                .child(ui::switch_small("exp-yt-chapters", y.chapters).on_click(cx.listener({
                    let c = y.chapters;
                    move |this, _, _, cx| this.set_youtube(|y| y.chapters = !c, cx)
                })))
                .child(chapters_el.flex_1().min_w_0())
                .into_any_element(),
        ));
        // the thumbnail: a frame at a chapter (or along the timeline), a picture, or YouTube's
        let from = self.export_range_pub().0;
        let mut tiles = div().flex().gap_1p5();
        for (i, t) in self.thumb_times().into_iter().enumerate() {
            let sel = y.thumbnail == Thumbnail::Frame(t);
            let picture = self.yt.thumbs.as_ref().and_then(|(_, f)| f.iter().find(|(at, _)| *at == t)).map(|(_, p)| p.clone());
            tiles = tiles.child(
                div()
                    .id(("exp-yt-thumb", i))
                    .relative()
                    .w(px(72.))
                    .h(px(40.))
                    .flex()
                    .items_end()
                    .justify_end()
                    .p_1()
                    .overflow_hidden()
                    .rounded(px(5.))
                    .bg(tok::bg_raised())
                    .children(picture.map(|p| img(p).absolute().inset_0().size_full().object_fit(ObjectFit::Cover)))
                    .border(px(if sel { 2. } else { 1. }))
                    .border_color(if sel { tok::live() } else { tok::border_strong() })
                    .cursor_pointer()
                    .text_size(px(10.))
                    .font_family(ui::MONO)
                    .text_color(gpui_kit::white())
                    .child(div().relative().px_0p5().rounded(px(2.)).bg(hsla(0., 0., 0., 0.55)).child(clock(t.saturating_sub(from))))
                    .tooltip(ui::tip("This frame as the thumbnail (click again for YouTube’s own pick)"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_youtube(|y| y.thumbnail = if sel { Thumbnail::Auto } else { Thumbnail::Frame(t) }, cx)
                    })),
            );
        }
        let file_sel = matches!(y.thumbnail, Thumbnail::File(_));
        let file_name = match &y.thumbnail {
            Thumbnail::File(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            _ => "File…".into(),
        };
        tiles = tiles.child(
            div()
                .id("exp-yt-thumb-file")
                .w(px(72.))
                .h(px(40.))
                .flex()
                .items_center()
                .justify_center()
                .px_1()
                .rounded(px(5.))
                .border(px(if file_sel { 2. } else { 1. }))
                .border_dashed()
                .border_color(if file_sel { tok::live() } else { tok::border_strong() })
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(tok::text_secondary())
                .child(div().truncate().child(file_name))
                .tooltip(ui::tip("A JPEG or PNG picture, 2 MB at most"))
                .on_click(cx.listener(|_, _, window, cx| {
                    let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Thumbnail".into()) });
                    cx.spawn_in(window, async move |this, cx| {
                        let Ok(Ok(Some(paths))) = paths.await else { return };
                        let Some(file) = paths.into_iter().next() else { return };
                        let _ = this.update(cx, |this, cx| this.set_youtube(|y| y.thumbnail = Thumbnail::File(file), cx));
                    })
                    .detach();
                })),
        );
        section = section.child(row("Thumbnail", tiles.into_any_element()));
        // who can watch it
        let privacy = y.privacy.clone();
        let current = match privacy.as_str() {
            "public" => 2u8,
            "unlisted" => 1,
            _ => 0,
        };
        section = section.child(row(
            "Visibility",
            div()
                .flex_1()
                .child(self.segmented("exp-yt-privacy".into(), &[("Private", 0u8), ("Unlisted", 1), ("Public", 2)], current, |this, v, cx| {
                    let p = ["private", "unlisted", "public"][v as usize].to_string();
                    this.set_youtube(|y| y.privacy = p, cx)
                }, cx))
                .into_any_element(),
        ));
        // a playlist
        let me = cx.entity().downgrade();
        let chosen = y.playlist.clone();
        let label = chosen.as_ref().map_or("None".to_string(), |p| p.1.clone());
        let lists = match &self.yt.playlists {
            Some(Ok(l)) => l.clone(),
            _ => Vec::new(),
        };
        let reading = self.yt.playlists.is_none();
        let picker = Button::new("exp-yt-playlist")
            .label(if reading && chosen.is_none() { "Reading playlists…".to_string() } else { label })
            .small()
            .outline()
            .w_full()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let none = me.clone();
                menu = menu.item(PopupMenuItem::new("None").checked(chosen.is_none()).on_click(move |_, _, cx| {
                    if let Some(me) = none.upgrade() {
                        me.update(cx, |this, cx| this.set_youtube(|y| y.playlist = None, cx));
                    }
                }));
                for (id, name) in lists.iter().cloned() {
                    let me = me.clone();
                    let on = chosen.as_ref().is_some_and(|p| p.0 == id);
                    menu = menu.item(PopupMenuItem::new(name.clone()).checked(on).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            let p = Some((id.clone(), name.clone()));
                            me.update(cx, |this, cx| this.set_youtube(|y| y.playlist = p, cx));
                        }
                    }));
                }
                menu
            });
        section = section.child(row("Playlist", picker.into_any_element()));
        if let Some(Err(e)) = &self.yt.playlists {
            section = section.child(row("", div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!("Playlists couldn’t be read: {e}")).into_any_element()));
        }
        section
    }

    /// The thumbnail tiles' times: the chapters' (after the first), else along the export.
    fn thumb_times(&self) -> Vec<u64> {
        let (from, to) = self.export_range_pub();
        let mut at: Vec<u64> = self
            .seq()
            .map(|s| chapters(s, (from, to), ChapterMode::On).into_iter().map(|(t, _)| from + t).filter(|t| *t > from).collect())
            .unwrap_or_default();
        if at.is_empty() {
            let len = to.saturating_sub(from);
            at = vec![from + len / 4, from + len / 2, from + len * 3 / 4];
        }
        at.truncate(3);
        at
    }

    /// For the check driver: the thumbnail a picture file, as the File… tile's picker gives it.
    pub fn check_youtube_thumb(&mut self, file: &str, cx: &mut Context<Self>) {
        let file = PathBuf::from(file);
        self.set_youtube(|y| y.thumbnail = Thumbnail::File(file), cx);
    }

    /// The Exports panel's upload rows: the one running, then those done (newest first).
    pub(super) fn youtube_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if let Some((title, f, stop)) = &self.yt.running {
            let stop = stop.clone();
            out.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.))
                            .child(ui::icon("upload").size(px(12.)).text_color(tok::text_secondary()))
                            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                            .child(div().flex_none().text_color(tok::text_secondary()).child(format!("YouTube {:.0}%", f * 100.0)))
                            .child(Button::new("ed-yt-stop").label("Stop").xsmall().ghost().on_click(move |_, _, _| stop.store(true, Ordering::Relaxed))),
                    )
                    .child(div().h(px(4.)).rounded_full().bg(tok::bg_raised()).child(div().h_full().rounded_full().bg(tok::live()).w(relative(f.clamp(0.0, 1.0)))))
                    .into_any_element(),
            );
        }
        for (n, done) in self.yt.done.iter().enumerate().rev() {
            out.push(match done {
                Ok((title, url, privacy)) => {
                    let url = url.clone();
                    let mut p = privacy.clone();
                    if let Some(c) = p.get_mut(0..1) {
                        c.make_ascii_uppercase();
                    }
                    div()
                        .id(("ed-yt-done", n))
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(28.))
                        .text_size(px(12.))
                        .child(ui::icon("check").size(px(12.)).text_color(tok::ok()))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(title.clone()))
                                .child(div().text_size(px(11.)).text_color(tok::ok()).child(format!("On YouTube · {p}"))),
                        )
                        .child(Button::new(("ed-yt-open", n)).label("Open ↗").xsmall().outline().on_click(move |_, _, cx| cx.open_url(&url)))
                        .into_any_element()
                }
                Err(e) => div()
                    .id(("ed-yt-done", n))
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(28.))
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(ui::icon("triangle-alert").flex_none().size(px(12.)))
                    .child(div().flex_1().min_w_0().child(format!("YouTube: {e}")))
                    .into_any_element(),
            });
        }
        let _ = cx;
        out
    }

    /// `editor.export.youtube.get` and `.set`.
    pub(super) fn api_youtube(&mut self, method: &str, p: &Value, cx: &mut Context<Self>) -> Result<Value, Refusal> {
        if self.seq().is_none() {
            return Err(Refusal::State("no project is open".into()));
        }
        if method.ends_with(".set") {
            let text = |k: &str| p.get(k).and_then(Value::as_str).map(String::from);
            if let Some(pr) = text("privacy")
                && !["private", "unlisted", "public"].contains(&pr.as_str())
            {
                return Err(Refusal::Invalid("`privacy` is private, unlisted or public".into()));
            }
            let playlist = match p.get("playlist") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => {
                    let id = v.as_str().ok_or_else(|| Refusal::Invalid("`playlist` is a playlist's id or null".into()))?.to_string();
                    let name = match &self.yt.playlists {
                        Some(Ok(l)) => l.iter().find(|(i, _)| *i == id).map(|(_, n)| n.clone()),
                        _ => None,
                    };
                    Some(Some((id.clone(), name.unwrap_or(id))))
                }
            };
            let thumb = match p.get("thumbnail_at_ms") {
                None => None,
                Some(Value::Null) => Some(Thumbnail::Auto),
                Some(v) => Some(Thumbnail::Frame(v.as_f64().filter(|v| *v >= 0.0).ok_or_else(|| Refusal::Invalid("`thumbnail_at_ms` is a time or null".into()))? as u64)),
            };
            let (on, chapters) = (p.get("on").and_then(Value::as_bool), p.get("chapters").and_then(Value::as_bool));
            self.set_youtube(
                |y| {
                    if let Some(v) = on {
                        y.on = v;
                    }
                    if let Some(t) = text("title") {
                        y.title = t.trim().chars().take(yt::TITLE_MAX).collect();
                    }
                    if let Some(d) = text("description") {
                        y.description = d;
                    }
                    if let Some(pr) = text("privacy") {
                        y.privacy = pr;
                    }
                    if let Some(pl) = playlist {
                        y.playlist = pl;
                    }
                    if let Some(c) = chapters {
                        y.chapters = c;
                    }
                    if let Some(t) = thumb {
                        y.thumbnail = t;
                    }
                },
                cx,
            );
        }
        let y = self.youtube();
        let chapters = self.youtube_chapters();
        Ok(json!({
            "on": y.on,
            "signed_in": channel().is_some(),
            "channel": channel(),
            "title": self.youtube_title(&y),
            "description": y.description,
            "privacy": y.privacy,
            "playlist": y.playlist.as_ref().map(|p| json!({"id": p.0, "name": p.1})),
            "playlists": match &self.yt.playlists { Some(Ok(l)) => l.iter().map(|(i, n)| json!({"id": i, "name": n})).collect::<Vec<_>>(), _ => Vec::new() },
            "chapters": y.chapters,
            "chapter_lines": chapters.as_ref().ok(),
            "chapters_why_not": chapters.err(),
            "thumbnail": match &y.thumbnail { Thumbnail::Auto => json!("auto"), Thumbnail::Frame(t) => json!({"at_ms": t}), Thumbnail::File(p) => json!({"file": p}) },
            "uploading": self.yt.running.as_ref().map(|r| r.1),
        }))
    }
}

/// The canvas's frame at `at`, at most 1280 wide, as a JPEG beside the exports (a thumbnail).
fn still(o: &super::Owned, at: u64) -> Option<PathBuf> {
    // (a picture that goes out: its faces found first)
    if !lightair_render::face_blur::prepare_at(o.view(), at) {
        return None;
    }
    let mut r = lightair_render::seqrender::SequenceRenderer::new(o.view()).ok()?;
    let px = r.frame(at);
    let (w, h) = r.out_size();
    let mut rgba = px;
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let img = image::RgbaImage::from_raw(w, h, rgba)?;
    let img = if w > 1280 { image::imageops::resize(&img, 1280, h * 1280 / w.max(1), image::imageops::FilterType::Triangle) } else { img };
    let path = std::env::temp_dir().join(format!("lightair-thumbnail-{}.jpg", std::process::id()));
    image::DynamicImage::ImageRgba8(img).to_rgb8().save(&path).ok()?;
    Some(path)
}
