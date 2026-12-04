//! "Can't read this file" (docs/plans/cant-read.md): what the Editor says when a file won't
//! open. On import, one note over the media panel lists the files that weren't added; a clip
//! whose file can't be read is drawn hatched with a ⚠, its player frame says so, and its
//! Inspector gives the reason and **Replace file…**.
//!
//! One function ([`describe`]) turns a reason into its one line and its ⓘ tooltip, and every
//! place uses it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use lightair_render::sequence::{Media, TrackKind};
use lightair_render::unreadable::{Cause, Format};

use super::{Done, EditSession};
use crate::ui::{self, tok};

/// A reason, as people read it: the line on screen and what to do (the ⓘ).
#[derive(Clone)]
pub(super) struct Described {
    pub line: SharedString,
    pub tip: SharedString,
}

const CONVERT: &str = "Convert it to MP4 (H.264) or MOV (ProRes) first.";

/// A reason in words: one short line, and the tooltip that says what to do.
pub(super) fn describe(cause: &Cause) -> Described {
    let (line, tip): (String, String) = match cause {
        Cause::Missing => (
            "The file isn't there.".into(),
            "It was moved or deleted. Replace file… points the clip at it again.".into(),
        ),
        Cause::Format(Format::Avi) => {
            ("AVI files can't be read.".into(), "Export it as MP4 from the app that made it.".into())
        }
        Cause::Format(Format::Asf) => ("Windows Media files can't be read.".into(), CONVERT.into()),
        Cause::Format(Format::Flv) => ("Flash video files can't be read.".into(), CONVERT.into()),
        Cause::Format(Format::MpegPs) => ("MPEG program stream files can't be read.".into(), CONVERT.into()),
        Cause::Format(Format::Unknown) => ("This kind of file can't be read.".into(), CONVERT.into()),
        Cause::Format(f) => (format!("{} files can't be read.", f.name()), CONVERT.into()),
        Cause::Codec(c) if c == "HEVC" => {
            ("This computer's graphics can't decode HEVC video.".to_string(), "Convert it to H.264 first.".into())
        }
        Cause::Codec(c) => {
            (format!("{c} can't be decoded on this computer."), format!("This file uses {c}. {CONVERT}"))
        }
        Cause::Damaged(_) => {
            ("This file is damaged.".into(), "Export or copy it again from where it came from.".into())
        }
        Cause::Other(_) => ("This file can't be read.".into(), CONVERT.into()),
    };
    Described { line: line.into(), tip: tip.into() }
}

/// A file that wasn't added.
#[derive(Clone)]
pub(super) struct Rejected {
    name: SharedString,
    why: Described,
}

/// What the Editor knows of files it can't read.
#[derive(Default)]
pub(super) struct CantRead {
    /// The import's note: the files that weren't added, and whether it's open (closing it
    /// shrinks it away; its rows stay until the next import replaces them).
    rejected: Vec<Rejected>,
    shown: bool,
    /// The project's files that were checked: `None` reads, `Some` doesn't.
    files: HashMap<PathBuf, Option<Described>>,
    asked: HashSet<PathBuf>,
}

impl CantRead {
    /// Why a file of the project can't be read (`None`: it can, or isn't checked yet).
    pub(super) fn why(&self, path: &Path) -> Option<&Described> {
        self.files.get(path)?.as_ref()
    }

    /// The import found these files unreadable (a new import replaces the note).
    pub(super) fn rejected(&mut self, files: Vec<(String, Cause)>) {
        self.shown = !files.is_empty();
        if self.shown {
            self.rejected =
                files.into_iter().map(|(name, c)| Rejected { name: name.into(), why: describe(&c) }).collect();
        }
    }

    pub(super) fn checked(&mut self, path: PathBuf, result: Result<(), Cause>) {
        self.files.insert(path, result.err().map(|c| describe(&c)));
    }

    /// A file replaced or put back: asked again next time.
    pub(super) fn forget(&mut self, path: &Path) {
        self.files.remove(path);
        self.asked.remove(path);
    }
}

/// Diagonal hatching across the element, in `colour`, lines `gap` apart (clipped to it).
pub(super) fn hatch(colour: Hsla, gap: f32) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let mut path = PathBuilder::stroke(px(1.));
            let mut x = -h;
            while x < w {
                path.move_to(point(b.origin.x + px(x), b.origin.y + b.size.height));
                path.line_to(point(b.origin.x + px(x + h), b.origin.y));
                x += gap;
            }
            if let Ok(path) = path.build() {
                window.with_content_mask(Some(ContentMask { bounds: b }), |window| window.paint_path(path, colour));
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}

/// The ⚠ that marks a file that can't be read.
fn warning(size: f32) -> impl IntoElement {
    ui::icon("triangle-alert").flex_none().size(px(size)).text_color(tok::error())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl EditSession {
    /// Imports and drops: the files read are made into media (sent as `put` says); the others
    /// go into the note, with why. Runs on a thread.
    pub(super) fn read_files(paths: Vec<PathBuf>, put: super::Put, tx: std::sync::mpsc::Sender<Done>) {
        let mut parts = Vec::new();
        let mut rejected = Vec::new();
        for p in &paths {
            let read = lightair_render::unreadable::check(p)
                .and_then(|()| Media::from_file(p).map_err(|_| lightair_render::unreadable::cause_of(p)));
            match read {
                Ok(m) => parts.push(super::Part::of(m)),
                Err(c) => rejected.push((file_name(p), c)),
            }
        }
        let _ = tx.send(Done::Rejected(rejected));
        if !parts.is_empty() {
            let _ = tx.send(Done::Media(parts, put, None));
        }
    }

    /// The project's files not checked yet, read (one thread, one after another) for whether
    /// they open.
    pub(super) fn want_checks(&mut self) {
        let Some(p) = self.project.as_ref() else { return };
        let wanted: Vec<PathBuf> = p
            .media
            .iter()
            .map(|m| m.path.clone())
            .filter(|path| !path.as_os_str().is_empty() && !self.cant_read.asked.contains(path))
            .collect();
        let mut seen = HashSet::new();
        let wanted: Vec<PathBuf> = wanted.into_iter().filter(|p| seen.insert(p.clone())).collect();
        if wanted.is_empty() {
            return;
        }
        self.cant_read.asked.extend(wanted.iter().cloned());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for path in wanted {
                let result = lightair_render::unreadable::check(&path);
                let _ = tx.send(Done::Checked(path, result));
            }
        });
    }

    /// Why a medium's file can't be read.
    pub(super) fn why_unreadable(&self, m: &Media) -> Option<&Described> {
        self.cant_read.why(&m.path)
    }

    /// The first clip on a picture or sound track in `from..to` whose file can't be read, by
    /// the file's name (the export refuses to start over it).
    #[allow(dead_code)] // the export's check, before it starts
    pub fn unreadable_clip_in(&self, from: u64, to: u64) -> Option<String> {
        let p = self.project.as_ref()?;
        let seq = self.seq()?;
        seq.tracks.iter().flat_map(|t| t.clips.iter()).filter(|c| c.start_ms < to && c.end_ms() > from).find_map(|c| {
            let m = p.media(c.media)?;
            self.cant_read
                .why(&m.path)
                .map(|_| m.path.file_name().map_or_else(|| m.name.clone(), |n| n.to_string_lossy().into_owned()))
        })
    }

    /// The player's frame while the picture at the playhead is a file that can't be read:
    /// hatched, with its name.
    pub(super) fn cant_read_frame(&self) -> Option<AnyElement> {
        let seq = self.seq()?;
        let p = self.project.as_ref()?;
        let at = self.playhead;
        let mut here = seq
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.start_ms <= at && at < c.end_ms());
        let first = here.next()?;
        // (only when nothing else is showing at that moment)
        let mut broken = std::iter::once(first)
            .chain(here)
            .map(|c| p.media(c.media).filter(|m| self.cant_read.why(&m.path).is_some()));
        let medium = broken.next()??;
        if broken.any(|m| m.is_none()) {
            return None;
        }
        let bounds = (*self.player_bounds.borrow())?;
        let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let aspect = seq.size.0.max(1) as f32 / seq.size.1.max(1) as f32;
        let (w, h) = if bw / bh.max(1.0) > aspect { (bh * aspect, bh) } else { (bw, bw / aspect) };
        Some(
            div()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .w(px(w))
                        .h(px(h))
                        .bg(tok::bg_panel())
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .px_3()
                        .child(hatch(tok::wash_faint(), 16.))
                        .child(warning(20.))
                        .child(
                            div()
                                .relative()
                                .max_w_full()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::text())
                                .child(format!("Can't read {}", file_name(&medium.path))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The Inspector's line for a clip whose file can't be read: the reason, with what to do
    /// behind an ⓘ, and Replace file….
    pub(super) fn cant_read_card(&self, m: &Media, cx: &mut Context<Self>) -> Option<AnyElement> {
        let why = self.why_unreadable(m)?.clone();
        let id = m.id;
        Some(
            div()
                .mx_3()
                .mb_2()
                .p_2p5()
                .rounded(px(6.))
                .bg(tok::bg_raised())
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().pt(px(1.)).child(warning(16.)))
                        .child(div().flex_1().min_w_0().text_size(px(13.)).line_height(px(18.)).child(why.line.clone()))
                        .child(div().pt(px(2.)).child(ui::info("ed-cant-read-tip", why.tip.clone()))),
                )
                .child(
                    div().flex().child(
                        Button::new("ed-replace-file")
                            .label("Replace file…")
                            .small()
                            .outline()
                            .on_click(cx.listener(move |this, _, window, cx| this.replace_file(id, window, cx))),
                    ),
                )
                .into_any_element(),
        )
    }

    /// Asks for a file and points the medium at it (the clips keep their places).
    fn replace_file(&mut self, id: lightair_model::Id, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Replace".into()),
        });
        let tx = self.tx.clone();
        cx.spawn_in(window, async move |_, _| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            std::thread::spawn(move || {
                let read = lightair_render::unreadable::check(&path)
                    .and_then(|()| Media::from_file(&path).map_err(|_| lightair_render::unreadable::cause_of(&path)));
                let _ = tx.send(Done::Relinked(id, read));
            });
        })
        .detach();
    }

    /// The replacement was read (or wasn't).
    pub(super) fn take_relinked(&mut self, id: lightair_model::Id, r: Result<Media, Cause>, cx: &mut Context<Self>) {
        match r {
            Err(c) => {
                self.note = Some(format!("That file can't be read either: {}", describe(&c).line).into());
            }
            Ok(new) => {
                if let Some(old) = self.medium(id).map(|m| m.path.clone()) {
                    self.cant_read.forget(&old);
                }
                self.cant_read.forget(&new.path);
                self.change(
                    |s| {
                        if let Some(m) = s.media_mut(id) {
                            m.path = new.path;
                            m.kind = new.kind;
                            m.duration_ms = new.duration_ms;
                            m.width = new.width;
                            m.height = new.height;
                            m.audio = new.audio;
                            m.tracks = new.tracks;
                        }
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The note over the media panel: "N files weren't added", a row for each, with its
    /// reason; closed with ×. It grows open and shrinks shut.
    pub(super) fn cant_read_note(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.cant_read.rejected.len();
        let rows = self.cant_read.rejected.clone();
        let close = cx.listener(|this, _, _, cx| {
            this.cant_read.shown = false;
            cx.notify();
        });
        ui::motion::reveal("ed-cant-read", 0.0, self.cant_read.shown, move || {
            div().px_3().pb_3().child(
                div()
                    .rounded(px(10.))
                    .bg(tok::bg_header())
                    .border_1()
                    .border_color(tok::border())
                    .shadow_lg()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pb_2()
                            .child(warning(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if n == 1 {
                                        "1 file wasn't added".to_string()
                                    } else {
                                        format!("{n} files weren't added")
                                    }),
                            )
                            .child(
                                ui::icon_button("ed-cant-read-close", "x", tok::text_secondary())
                                    .flex_none()
                                    .on_click(close),
                            ),
                    )
                    .children(rows.into_iter().enumerate().map(|(i, r)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .py_2()
                            .border_t_1()
                            .border_color(tok::border())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(div().min_w_0().truncate().text_size(px(13.)).child(r.name))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .line_height(px(15.))
                                            .text_color(tok::text_secondary())
                                            .child(r.why.line),
                                    ),
                            )
                            .child(ui::info(("ed-cant-read-tip", i), r.why.tip))
                    })),
            )
        })
    }
}
