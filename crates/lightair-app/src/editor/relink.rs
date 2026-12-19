//! Relink media (docs/plans/batch-relink.md): when two or more files the project uses are
//! offline, a banner over the media panel opens a sheet. Point it at the folder the media moved
//! to and each offline file is matched (by name, then the same name with another extension, then
//! the same length); the checked matches are relinked together, in one undo step. Nothing is
//! copied or moved: the media just points at the new place.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::Disableable;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::{Media, MediaKind};
use lightair_render::unreadable::Cause;

use super::{Done, EditSession};
use crate::cant_read::describe;
use crate::ui::{self, tok};

const ROW: f32 = 44.0;
/// Files looked at in a folder, and how many are opened to compare lengths.
const SCAN_LIMIT: usize = 100_000;
const PROBE_LIMIT: usize = 400;
const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "mp3", "wav", "aif", "aiff", "m4a", "flac", "ogg",
    "aac", "opus", "png", "jpg", "jpeg", "heic", "tif", "tiff", "gif", "webp",
];

/// One offline file: the media that use it, and what was found for it.
#[derive(Clone)]
struct Row {
    ids: Vec<Id>,
    old: PathBuf,
    name: SharedString,
    clips: usize,
    duration_ms: u64,
    found: Vec<PathBuf>,
    pick: usize,
    checked: bool,
    failed: Option<SharedString>,
}

impl Row {
    fn chosen(&self) -> Option<&PathBuf> {
        self.found.get(self.pick)
    }
}

/// The sheet, open.
#[derive(Default)]
pub(super) struct Sheet {
    rows: Vec<Row>,
    folder: Option<PathBuf>,
    subfolders: bool,
    scanning: bool,
    /// Which scan's answer is wanted (a newer one makes older ones stale).
    scan: u64,
    relinking: bool,
}

/// What a scan found for one offline file.
pub(super) type Found = (PathBuf, Vec<PathBuf>);

fn lower_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn lower_stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn is_media_file(p: &Path) -> bool {
    p.extension().is_some_and(|e| MEDIA_EXTENSIONS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// The files under `folder` (and its folders, when `deep`), without hidden ones.
fn walk(folder: &Path, deep: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(folder.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for e in read.flatten() {
            if out.len() >= SCAN_LIMIT {
                return out;
            }
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                if deep && depth < 8 {
                    stack.push((e.path(), depth + 1));
                }
            } else {
                out.push(e.path());
            }
        }
    }
    out.sort();
    out
}

/// Matches for each wanted file (`old path`, its length): the same name first, then the same
/// name with another extension, then a file of the same length. Several equal ones are all kept;
/// a folder where another file was found alone is preferred for the rest.
pub(super) fn find(folder: &Path, deep: bool, wanted: &[(PathBuf, u64)]) -> Vec<Found> {
    let files = walk(folder, deep);
    let mut by_name: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut by_stem: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for f in &files {
        by_name.entry(lower_name(f)).or_default().push(f.clone());
        if is_media_file(f) {
            by_stem.entry(lower_stem(f)).or_default().push(f.clone());
        }
    }
    let mut probed: HashMap<PathBuf, Option<u64>> = HashMap::new();
    let mut probes = 0usize;
    let mut out: Vec<Found> = wanted
        .iter()
        .map(|(old, duration)| {
            let mut found = by_name.get(&lower_name(old)).cloned().unwrap_or_default();
            if found.is_empty() {
                found = by_stem.get(&lower_stem(old)).cloned().unwrap_or_default();
            }
            if found.is_empty() && *duration > 0 && is_media_file(old) && !is_still(old) {
                for f in files.iter().filter(|f| is_media_file(f) && !is_still(f)) {
                    let at = match probed.get(f) {
                        Some(a) => *a,
                        None => {
                            let a = (probes < PROBE_LIMIT)
                                .then(|| {
                                    probes += 1;
                                    lightair_render::media::contents(f).ok().map(|c| c.duration_ms)
                                })
                                .flatten();
                            probed.insert(f.clone(), a);
                            a
                        }
                    };
                    if at.is_some_and(|d| d.abs_diff(*duration) <= 40) {
                        found.push(f.clone());
                    }
                }
            }
            (old.clone(), found)
        })
        .collect();
    // the folders where a file was found alone are tried first for the others
    let folders: Vec<PathBuf> =
        out.iter().filter(|(_, f)| f.len() == 1).filter_map(|(_, f)| f[0].parent().map(Path::to_path_buf)).collect();
    for (_, f) in out.iter_mut().filter(|(_, f)| f.len() > 1) {
        let near: Vec<PathBuf> =
            f.iter().filter(|p| p.parent().is_some_and(|d| folders.iter().any(|x| x == d))).cloned().collect();
        if !near.is_empty() {
            *f = near;
        }
    }
    out
}

fn is_still(p: &Path) -> bool {
    p.extension().is_some_and(|e| {
        matches!(
            e.to_string_lossy().to_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "heic" | "tif" | "tiff" | "gif" | "webp"
        )
    })
}

/// The folder part of a match, relative to the folder looked in ("Cam A/").
fn where_found(root: &Path, file: &Path) -> String {
    let dir = file.parent().unwrap_or(file);
    match dir.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => {
            root.file_name().map_or_else(|| "/".to_string(), |n| format!("{}/", n.to_string_lossy()))
        }
        Ok(rel) => format!("{}/", rel.display()),
        Err(_) => dir.display().to_string(),
    }
}

impl EditSession {
    /// The offline files the project uses (a file once, however many media use it).
    fn offline_files(&self) -> Vec<(PathBuf, Vec<Id>)> {
        let Some(p) = self.project.as_ref() else { return Vec::new() };
        let mut out: Vec<(PathBuf, Vec<Id>)> = Vec::new();
        for m in &p.media {
            if m.kind == MediaKind::Composition
                || m.path.as_os_str().is_empty()
                || self.cant_read.why(&m.path).is_none()
            {
                continue;
            }
            match out.iter_mut().find(|(path, _)| *path == m.path) {
                Some((_, ids)) => ids.push(m.id),
                None => out.push((m.path.clone(), vec![m.id])),
            }
        }
        out
    }

    /// The banner over the media panel when two or more files are offline.
    pub(super) fn offline_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let n = self.offline_files().len();
        (n >= 2).then(|| {
            div()
                .flex_none()
                .mx_3()
                .mb_2()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .bg(tok::bg_raised())
                .flex()
                .items_center()
                .gap_2()
                .child(ui::icon("triangle-alert").flex_none().size(px(16.)).text_color(tok::error()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{n} files are offline")),
                )
                .child(
                    Button::new("ed-relink-open")
                        .label("Relink…")
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| this.open_relink(cx))),
                )
                .into_any_element()
        })
    }

    pub(super) fn open_relink(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.project.as_ref() else { return };
        let rows = self
            .offline_files()
            .into_iter()
            .map(|(old, ids)| {
                let clips = p
                    .canvases
                    .iter()
                    .chain(&p.compounds)
                    .flat_map(|c| c.sequence.tracks.iter())
                    .flat_map(|t| t.clips.iter())
                    .filter(|c| ids.contains(&c.media))
                    .count();
                let duration_ms = p.media(ids[0]).map_or(0, |m| m.duration_ms);
                let name: SharedString =
                    old.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
                Row { ids, old, name, clips, duration_ms, found: Vec::new(), pick: 0, checked: false, failed: None }
            })
            .collect();
        self.cant_read.relink = Some(Sheet { rows, subfolders: true, ..Default::default() });
        cx.notify();
    }

    /// Test copies: the sheet open, looking in `folder` when given.
    pub fn check_relink(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        self.open_relink(cx);
        if folder.is_some() {
            self.scan_relink(folder, cx);
        }
    }

    fn close_relink(&mut self, cx: &mut Context<Self>) {
        self.cant_read.relink = None;
        cx.notify();
    }

    /// Asks for the folder the media moved to.
    fn choose_relink_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(folder) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.scan_relink(Some(folder), cx));
        })
        .detach();
    }

    /// Looks in the folder (a thread, once), for every offline file.
    fn scan_relink(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(s) = self.cant_read.relink.as_mut() else { return };
        if let Some(f) = folder {
            s.folder = Some(f);
        }
        let Some(folder) = s.folder.clone() else { return };
        s.scan += 1;
        s.scanning = true;
        let (gen_, deep) = (s.scan, s.subfolders);
        let wanted: Vec<(PathBuf, u64)> = s.rows.iter().map(|r| (r.old.clone(), r.duration_ms)).collect();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let found = find(&folder, deep, &wanted);
            let _ = tx.send(Done::RelinkScan(gen_, found));
        });
        cx.notify();
    }

    pub(super) fn take_relink_scan(&mut self, gen_: u64, found: Vec<Found>, cx: &mut Context<Self>) {
        let Some(s) = self.cant_read.relink.as_mut() else { return };
        if s.scan != gen_ {
            return;
        }
        s.scanning = false;
        for r in &mut s.rows {
            r.found = found.iter().find(|(old, _)| *old == r.old).map(|(_, f)| f.clone()).unwrap_or_default();
            r.pick = 0;
            // a match by length alone, among several, isn't checked: it's a guess
            r.checked = !r.found.is_empty()
                && (r.found.len() == 1 || r.found.iter().any(|f| lower_stem(f) == lower_stem(&r.old)));
            r.failed = None;
        }
        cx.notify();
    }

    /// Reads each checked match (a thread, as a single relink does) and relinks them together.
    fn relink_checked(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.cant_read.relink.as_mut() else { return };
        if s.relinking {
            return;
        }
        let wanted: Vec<(PathBuf, PathBuf)> =
            s.rows.iter().filter(|r| r.checked).filter_map(|r| Some((r.old.clone(), r.chosen()?.clone()))).collect();
        if wanted.is_empty() {
            return;
        }
        s.relinking = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let read = wanted
                .into_iter()
                .map(|(old, new)| {
                    let r = lightair_render::unreadable::check(&new)
                        .and_then(|()| Media::from_file(&new).map_err(|_| lightair_render::unreadable::cause_of(&new)));
                    (old, r)
                })
                .collect();
            let _ = tx.send(Done::RelinkedAll(read));
        });
        cx.notify();
    }

    pub(super) fn take_relinked_all(&mut self, read: Vec<(PathBuf, Result<Media, Cause>)>, cx: &mut Context<Self>) {
        let mut apply: Vec<(Vec<Id>, Media)> = Vec::new();
        let mut failed: Vec<(PathBuf, String)> = Vec::new();
        for (old, r) in read {
            match r {
                Ok(new) => {
                    let ids = self
                        .cant_read
                        .relink
                        .as_ref()
                        .and_then(|s| s.rows.iter().find(|r| r.old == old))
                        .map(|r| r.ids.clone())
                        .unwrap_or_default();
                    self.cant_read.forget(&old);
                    self.cant_read.forget(&new.path);
                    apply.push((ids, new));
                }
                Err(c) => failed.push((old, describe(&c).line.to_string())),
            }
        }
        let done = apply.len();
        if done > 0 {
            self.change(
                move |s| {
                    for (ids, new) in apply {
                        for id in ids {
                            if let Some(m) = s.media_mut(id) {
                                super::cant_read::point_at(m, new.clone());
                            }
                        }
                    }
                },
                cx,
            );
            self.note =
                Some(if done == 1 { "Relinked 1 file".to_string() } else { format!("Relinked {done} files") }.into());
        }
        let keep = !failed.is_empty();
        if let Some(s) = self.cant_read.relink.as_mut() {
            s.relinking = false;
            if keep {
                // what was relinked leaves the list; the rest stay, with why
                s.rows.retain(|r| !r.checked || failed.iter().any(|(o, _)| *o == r.old));
                for r in &mut s.rows {
                    if let Some((_, why)) = failed.iter().find(|(o, _)| *o == r.old) {
                        r.failed = Some(why.clone().into());
                        r.checked = false;
                    }
                }
            }
        }
        if !keep {
            self.cant_read.relink = None;
        }
        cx.notify();
    }

    /// The sheet, over the Editor.
    pub(super) fn relink_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.cant_read.relink.as_ref()?;
        let total = s.rows.len();
        let found = s.rows.iter().filter(|r| !r.found.is_empty()).count();
        let checked = s.rows.iter().filter(|r| r.checked && !r.found.is_empty()).count();
        let root = s.folder.clone();
        let chosen = root.is_some();

        let folder_line = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .pb_3()
            .child(div().flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Look in"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .text_size(px(12.))
                    .when(!chosen, |d| d.text_color(tok::text_tertiary()))
                    .child(div().min_w_0().truncate().child(match &root {
                        Some(f) => f.display().to_string(),
                        None => "Choose the folder your media moved to".to_string(),
                    })),
            )
            .child(
                Button::new("ed-relink-choose")
                    .label("Choose…")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.choose_relink_folder(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Subfolders"))
                    .child(ui::info(
                        "ed-relink-sub-tip",
                        "Looks in folders inside it too. Files are matched by name first, then by length, so a renamed copy is still found.",
                    ))
                    .child(ui::switch_small("ed-relink-sub", s.subfolders).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(s) = this.cant_read.relink.as_mut() {
                            s.subfolders = !s.subfolders;
                        }
                        this.scan_relink(None, cx);
                    }))),
            );

        let rows = std::sync::Arc::new(s.rows.clone());
        let (me, root_for_rows) = (cx.entity().downgrade(), root.clone());
        let list = uniform_list("ed-relink-list", total, move |range, _, _| {
            range
                .map(|i| {
                    let r = &rows[i];
                    let ok = !r.found.is_empty();
                    let on = r.checked && ok;
                    let me_check = me.clone();
                    let me_pick = me.clone();
                    let place = match (&root_for_rows, r.chosen()) {
                        (Some(root), Some(f)) => where_found(root, f),
                        _ => String::new(),
                    };
                    let many = r.found.len() > 1;
                    div()
                        .id(("ed-relink-row", i))
                        .w_full()
                        .h(px(ROW))
                        .px_5()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_t_1()
                        .border_color(tok::border())
                        .child(
                            div()
                                .id(("ed-relink-check", i))
                                .flex_none()
                                .size(px(16.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(if on { tok::ok() } else { tok::border_strong() })
                                .when(on, |d| d.bg(tok::ok()))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(ok, |d| d.cursor_pointer())
                                .when(on, |d| d.child(ui::icon("check").size(px(12.)).text_color(rgb(0x000000))))
                                .when(ok, |d| {
                                    d.on_click(move |_, _, cx| {
                                        let _ = me_check.update(cx, |this, cx| {
                                            if let Some(s) = this.cant_read.relink.as_mut()
                                                && let Some(r) = s.rows.get_mut(i)
                                            {
                                                r.checked = !r.checked;
                                            }
                                            cx.notify();
                                        });
                                    })
                                }),
                        )
                        .child(
                            ui::icon(if r.failed.is_some() || !ok { "triangle-alert" } else { "check" })
                                .flex_none()
                                .size(px(14.))
                                .text_color(if ok && r.failed.is_none() { tok::ok() } else { tok::error() }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().min_w_0().truncate().text_size(px(13.)).child(r.name.clone()))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(11.))
                                        .text_color(if r.failed.is_some() {
                                            tok::error()
                                        } else {
                                            tok::text_tertiary()
                                        })
                                        .child(match (&r.failed, r.clips) {
                                            (Some(why), _) => why.to_string(),
                                            (None, 1) => "1 clip".to_string(),
                                            (None, n) => format!("{n} clips"),
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .id(("ed-relink-found", i))
                                .flex_none()
                                .max_w(px(190.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if ok { tok::text_secondary() } else { tok::text_tertiary() })
                                .when(many, |d| {
                                    d.cursor_pointer().hover(|d| d.text_color(tok::text())).on_click(move |_, _, cx| {
                                        // several files match: each click shows the next
                                        let _ = me_pick.update(cx, |this, cx| {
                                            if let Some(s) = this.cant_read.relink.as_mut()
                                                && let Some(r) = s.rows.get_mut(i)
                                            {
                                                r.pick = (r.pick + 1) % r.found.len().max(1);
                                            }
                                            cx.notify();
                                        });
                                    })
                                })
                                .child(if !ok {
                                    "Not found".to_string()
                                } else if many {
                                    format!("{place} ({} of {})", r.pick + 1, r.found.len())
                                } else {
                                    place
                                }),
                        )
                        .into_any_element()
                })
                .collect()
        })
        .h(px(ROW * 7.))
        .when(total <= 7, |d| d.h(px(ROW * total.max(1) as f32)));

        let status = if s.scanning {
            "Looking…".to_string()
        } else if chosen {
            format!("{found} of {total} found")
        } else {
            format!("{total} files offline")
        };
        let label = if checked == 0 { "Relink".to_string() } else { format!("Relink {checked}") };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .bg(tok::bg_app().opacity(0.35))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child(status))
                    .child(ui::info(
                        "ed-relink-foot-tip",
                        "Unchecked or not found files stay offline. Nothing is copied or moved: clips just point at the new place.",
                    )),
            )
            .child(
                Button::new("ed-relink-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_relink(cx))),
            )
            .child(
                Button::new("ed-relink-go")
                    .label(label)
                    .small()
                    .primary()
                    .disabled(checked == 0 || s.scanning || s.relinking)
                    .on_click(cx.listener(|this, _, _, cx| this.relink_checked(cx))),
            );

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.6))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_relink(cx)))
                .child(
                    div()
                        .id("ed-relink-sheet")
                        .flex()
                        .flex_col()
                        .w(px(600.))
                        .max_h(relative(0.9))
                        .overflow_hidden()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            if ev.keystroke.key == "escape" {
                                this.close_relink(cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(48.))
                                .px_5()
                                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Relink media"))
                                .child(div().flex_1())
                                .child(
                                    ui::icon_button("ed-relink-x", "x", tok::text_tertiary())
                                        .on_click(cx.listener(|this, _, _, cx| this.close_relink(cx))),
                                ),
                        )
                        .child(folder_line)
                        .child(div().min_h_0().w_full().child(list))
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
