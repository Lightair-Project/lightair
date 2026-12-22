//! What's inside a Studio studio_take, on its Library card: its parts (the screen or camera, each
//! object of its scene, each recorded mixer track), each sent to the Editor on its own or
//! exported as a file; and each remote guest's own files (their camera and voice, recorded in
//! their browser), filling in as they arrive, with Add a guest's file… for one sent another way.

use super::*;
use lightair_render::sequence::{Media, Part};

/// A studio_take item's folder.
pub(super) fn studio_take_folder(item: &Item) -> Option<PathBuf> {
    item.files
        .iter()
        .find_map(|f| f.path.parent().filter(|p| lightair_store::recordings::is_raw_folder(p)).map(Path::to_path_buf))
}

/// Where a recording's remote guests' own files are: a raw recording's own folder, or the
/// folder beside a normal recording's file (named as its file).
pub(super) fn guests_folder(item: &Item) -> Option<PathBuf> {
    match item.kind {
        Kind::StudioTake => studio_take_folder(item),
        Kind::Recording => item.files.first().map(|f| f.path.with_extension("")),
        _ => None,
    }
}

/// Whether `part`'s file can't be handed out as it is: it has the real picture under a privacy
/// cut, or faces that were blurred live, or is a place in a video shared with others.
fn needs_making(part: &Part) -> bool {
    part.media.as_ref().is_some_and(|m| {
        m.kind == lightair_render::sequence::MediaKind::Video
            && (m.path.extension().is_some_and(|e| e == lightair_render::slots::EXTENSION)
                || !lightair_render::covers::covered(m).is_empty()
                || lightair_render::face_blur::was_on(m).is_some())
    })
}

/// `part`'s picture alone at its own size, black where a privacy cut hid it and its faces blurred
/// where they were, written beside `out`
/// (see-through where it is). `None`: its file is that already.
fn made_alone(part: &Part, out: &Path) -> Option<Result<PathBuf, String>> {
    use lightair_render::exporter::{ExportSettings, PRESETS};
    use lightair_render::sequence::{Clip, SeqRef, Sequence};
    if !needs_making(part) {
        return None;
    }
    let m = part.media.clone()?;
    let mut seq = Sequence::new((m.width.max(2) & !1, m.height.max(2) & !1), 30);
    seq.fps = lightair_render::media::probe(&m.path).ok().map(|p| p.fps).filter(|f| *f > 1.0).unwrap_or(30.0);
    let mut clip = Clip::new(m.id, 0, m.duration_ms.max(1));
    clip.muted = true;
    clip.effects.extend(lightair_render::face_blur::was_on(&m));
    seq.tracks[0].clips.push(clip);
    lightair_render::covers::cover_medium(&mut seq, &m);
    let clear = cfg!(target_os = "macos") && m.premultiplied();
    let see_through = PRESETS.iter().find(|p| p.0 == "HEVC (transparent)").filter(|_| clear);
    let settings = ExportSettings { audio: None, ..see_through.map_or_else(ExportSettings::default, |p| p.2) };
    let media = [m];
    let view = SeqRef::new(&media, &seq);
    let made = lightair_render::seqrender::SequenceRenderer::new(view)
        .and_then(|mut r| r.export_with(out, &settings, (0, seq.duration_ms()), |_| true));
    Some(made.map_err(|e| e.to_string()))
}

/// A part's icon.
pub(crate) fn part_icon(p: &Part) -> &'static str {
    use lightair_render::sequence::PartKind as K;
    match p.kind() {
        Some(K::Screen) => "monitor",
        Some(K::Video) => "video",
        Some(K::Sound) => "audio-lines",
        Some(K::Picture) => "image",
        Some(K::Text) => "type",
        Some(K::Shape) => "square",
        None => "file",
    }
}

/// A raw recording's guests and their files, as last read (`lightair_store::raw_guests`).
pub(super) type GuestFiles = lightair_store::raw_guests::RawGuest;

/// How far a guest's files have come (0–1) as their page reports the upload, while any is
/// coming; `None`: not known (they aren't on the call now).
fn progress(guest: &GuestFiles, rec: &str) -> Option<f32> {
    let up = crate::shell::guests::Facts::of(&guest.key).upload.filter(|u| u.rec == rec && !u.complete)?;
    (up.total > 0).then(|| (up.here as f64 / up.total as f64).clamp(0.0, 1.0) as f32)
}

/// Copies files a guest sent another way into the raw recording at `folder` (its
/// `guests/added/`), each lined up by its timestamps; how each was placed (on a thread: the disk).
pub(crate) fn add_guest_files(
    folder: &Path,
    files: Vec<PathBuf>,
) -> std::io::Result<Vec<lightair_store::raw_guests::Placed>> {
    let dir = folder.join("guests").join("added");
    std::fs::create_dir_all(&dir)?;
    let mut placed = Vec::new();
    for f in files {
        let Some(name) = f.file_name() else { continue };
        if lightair_store::raw_guests::kind_by_name(&f).is_none() {
            continue;
        }
        let to = dir.join(name);
        std::fs::copy(&f, &to)?;
        placed.push(lightair_render::guests::place_added(folder, &to));
    }
    Ok(placed)
}

/// The guests' recording's id for a recording (as `Studio::guests_recording` names it).
fn rec_of(item: &Item) -> String {
    match item.kind {
        Kind::StudioTake => format!("raw-{}", item.started_ms),
        _ => format!("rec-{}", item.started_ms),
    }
}

/// A first name.
fn first(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

impl Library {
    /// Reads a raw recording's guests' files again (they fill in after the show); while any is
    /// still coming, again every 2 s (drawn again only when something changed).
    pub(super) fn read_guests(&mut self, item: &Item, cx: &mut Context<Self>) {
        let Some(folder) = guests_folder(item) else { return };
        if !self.guests_reading.insert(item.id) {
            return;
        }
        let (id, rec) = (item.id, rec_of(item));
        cx.spawn(async move |this, cx| {
            // how far each guest coming was when last drawn (whole per cent)
            let mut shown: Vec<Option<u8>> = Vec::new();
            loop {
                let f = folder.clone();
                let (found, cameras) = cx
                    .background_executor()
                    .spawn(async move {
                        (lightair_store::raw_guests::read(&f), lightair_store::raw_guests::host_pictures(&f))
                    })
                    .await;
                let coming = found.iter().any(GuestFiles::coming);
                let alive = this.update(cx, |this, cx| {
                    this.host_pictures.insert(id, cameras);
                    if this.guest_files.get(&id) != Some(&found) {
                        this.guest_files.insert(id, found);
                        cx.notify();
                    } else if coming {
                        // how far, as the guests' pages say (changes without the disk): drawn
                        // again when a whole per cent changed
                        let now: Vec<Option<u8>> = found
                            .iter()
                            .filter(|g| g.coming())
                            .map(|g| progress(g, &rec).map(|f| (f * 100.0) as u8))
                            .collect();
                        if now != shown {
                            shown = now;
                            cx.notify();
                        }
                    }
                });
                if alive.is_err() || !coming {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            }
            let _ = this.update(cx, |this, _| {
                this.guests_reading.remove(&id);
            });
        })
        .detach();
    }

    /// Add a guest's file…: one they sent another way (Download my recording), copied into the
    /// recording's guests' folder and lined up by its timestamps (lightair_render::guests::
    /// place_added): theirs by when their track started, else by the time inside the file, else
    /// at the start (said so: slide it into place in the Editor).
    fn add_guest_file(&mut self, item: &Item, cx: &mut Context<Self>) {
        let Some(folder) = guests_folder(item) else { return };
        let item = item.clone();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(files))) = picked.await else { return };
            let r = cx.background_executor().spawn(async move { add_guest_files(&folder, files) }).await;
            let _ = this.update(cx, |this, cx| this.guest_files_added(&item, r, cx));
        })
        .detach();
    }

    /// Files dropped onto a recording's card: added as Add a guest's file… adds them (video and
    /// sound files only).
    pub(super) fn drop_guest_files(&mut self, item: &Item, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(folder) = guests_folder(item) else { return };
        let item = item.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { add_guest_files(&folder, paths) }).await;
            let _ = this.update(cx, |this, cx| this.guest_files_added(&item, r, cx));
        })
        .detach();
    }

    /// What adding guests' files did, said; the guests read again.
    fn guest_files_added(
        &mut self,
        item: &Item,
        r: std::io::Result<Vec<lightair_store::raw_guests::Placed>>,
        cx: &mut Context<Self>,
    ) {
        use lightair_store::raw_guests::Placed;
        self.note = Some(match r {
            Err(e) => format!("The file couldn't be added: {e}").into(),
            Ok(p) if p.is_empty() => "That isn't a video or sound file.".into(),
            Ok(p) if p.contains(&Placed::AtStart) => {
                "Added at the recording's start (nothing in it said when it was recorded): slide it into place in the Editor."
                    .into()
            }
            Ok(p) if p.contains(&Placed::ByFile) => "Added, lined up by the time inside the file.".into(),
            Ok(_) => "Added where the guest's own recording started.".into(),
        });
        self.read_guests(item, cx);
        cx.notify();
    }

    /// For the check driver: `file` dropped onto the newest raw recording's card (added as Add
    /// a guest's file… adds one: copied and lined up).
    pub(crate) fn hook_add_guest_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.reload(cx);
        let raw = self
            .indexes
            .values()
            .flat_map(|i| i.newest_first().into_iter().cloned().collect::<Vec<_>>())
            .find(|i| i.kind == Kind::StudioTake);
        let Some(item) = raw else { return };
        // (as a file dropped onto its card)
        tracing::info!(file = %file.display(), "CHECK guest file dropped");
        self.drop_guest_files(&item, vec![file], cx);
    }

    /// On a raw recording's card while guests' files are coming: whose and how far
    /// ("Maya's files · 72%", "2 guests' files · 40%").
    pub(super) fn guest_pill(&self, item: &Item) -> Option<Div> {
        let guests = self.guest_files.get(&item.id)?;
        let rec = rec_of(item);
        let coming: Vec<&GuestFiles> = guests.iter().filter(|g| g.coming()).collect();
        if coming.is_empty() {
            return None;
        }
        let known: Vec<f32> = coming.iter().filter_map(|g| progress(g, &rec)).collect();
        let how_far = (!known.is_empty()).then(|| known.iter().sum::<f32>() / known.len() as f32);
        let who = match coming.as_slice() {
            [one] => format!("{}'s files", first(&one.name)),
            more => format!("{} guests' files", more.len()),
        };
        let words = match how_far {
            Some(f) => format!("{who} · {:.0}%", (f * 100.0).floor()),
            None => format!("{who} coming"),
        };
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .max_w_full()
                .px_1p5()
                .py_0p5()
                .rounded(px(5.))
                .bg(tok::bg_raised())
                .text_size(px(11.))
                .text_color(tok::text())
                .child(ui::icon("upload").flex_none().size(px(11.)).text_color(tok::text_secondary()))
                .child(div().min_w_0().truncate().child(words)),
        )
    }

    /// The guests' files under a raw recording's parts, as cameras after the host's (B, C…) and
    /// voices: each one's progress while it's coming, when it arrived once it has; then Open in
    /// the Editor (which fills them in as they arrive) and Add a guest's file….
    fn guest_rows(&self, dir: &Path, item: &Item, n: usize, host_cameras: usize, cx: &mut Context<Self>) -> Div {
        let guests = self.guest_files.get(&item.id).cloned().unwrap_or_default();
        let rec = rec_of(item);
        let mut col = div().flex().flex_col().gap_0p5();
        let mut letter = host_cameras;
        let mut row_no = 0;
        let mut coming_names: Vec<String> = Vec::new();
        for guest in &guests {
            let f = progress(guest, &rec);
            if guest.coming() {
                coming_names.push(first(&guest.name).to_string());
            }
            // their pictures (Camera B, C…), then their voice
            let mut rows: Vec<(String, &'static str, &lightair_store::raw_guests::GuestFile)> = Vec::new();
            for p in guest.pictures() {
                let name = match p.kind {
                    lightair_store::raw_guests::GuestKind::Screen => "Screen".to_string(),
                    _ => format!("Camera {}", (b'A' + (letter as u8).min(25)) as char),
                };
                if p.kind != lightair_store::raw_guests::GuestKind::Screen {
                    letter += 1;
                }
                rows.push((
                    name,
                    if p.kind == lightair_store::raw_guests::GuestKind::Screen { "monitor" } else { "video" },
                    p,
                ));
            }
            if let Some(v) = guest.voice() {
                rows.push(("Voice".into(), "audio-lines", v));
            }
            for (role, icon, file) in rows {
                row_no += 1;
                let arrived =
                    file.arrived.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%H:%M").to_string());
                let at_start = file.added == Some(lightair_store::raw_guests::Placed::AtStart);
                let status: AnyElement = if !file.here {
                    match f {
                        Some(f) => div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .w(px(44.))
                                    .h(px(3.))
                                    .rounded_full()
                                    .bg(tok::border_strong())
                                    .child(div().h_full().w(relative(f)).rounded_full().bg(tok::text())),
                            )
                            .child(
                                div()
                                    .w(px(26.))
                                    .text_right()
                                    .text_size(px(10.))
                                    .font_family(crate::ui::MONO)
                                    .text_color(tok::text_secondary())
                                    .child(format!("{:.0}%", (f * 100.0).floor())),
                            )
                            .into_any_element(),
                        None => div()
                            .flex_none()
                            .text_size(px(10.))
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_tertiary())
                            .child("waiting")
                            .into_any_element(),
                    }
                } else {
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_family(crate::ui::MONO)
                                .text_color(if at_start { tok::warn() } else { tok::text_tertiary() })
                                .child(if at_start {
                                    "at the start".to_string()
                                } else {
                                    arrived.as_ref().map_or_else(String::new, |a| format!("arrived {a}"))
                                }),
                        )
                        .when(!at_start, |d| d.child(ui::icon("check").size(px(11.)).text_color(tok::ok())))
                        .into_any_element()
                };
                let tip = if at_start {
                    Some("Nothing in it said when it was recorded: it's at the start. Slide it into place in the Editor.".to_string())
                } else if !file.here {
                    Some(format!(
                        "{}'s {} is on its way; it fills in by itself",
                        first(&guest.name),
                        role.to_lowercase()
                    ))
                } else {
                    None
                };
                col = col.child(
                    div()
                        .id(("lib-guest-file", n * 4096 + row_no))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_1p5()
                        .h(px(24.))
                        .rounded(px(6.))
                        .when_some(tip, |d, t| d.tooltip(ui::tip(t)))
                        .child(ui::icon(icon).flex_none().size(px(13.)).text_color(tok::text_tertiary()))
                        .child(
                            div()
                                .flex_none()
                                .w(px(58.))
                                .text_size(px(11.))
                                .text_color(tok::text_tertiary())
                                .child(role),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(tok::text())
                                .child(guest.name.clone()),
                        )
                        .child(status),
                );
            }
        }
        // what it says while files are coming, and what to do
        let it = item.clone();
        let (dir, id) = (Some(dir.to_path_buf()), item.id);
        let waiting = match coming_names.as_slice() {
            [] => None,
            [one] => Some(format!("{one}'s files fill in as they arrive")),
            more => Some(format!("{} guests' files fill in as they arrive", more.len())),
        };
        col.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .pt_1p5()
                .mt_1()
                .border_t_1()
                .border_color(tok::border())
                .when_some(waiting, |d, w| {
                    d.child(div().px_1p5().truncate().text_size(px(11.)).text_color(tok::text_tertiary()).child(w))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .when_some(dir, |d, dir| {
                            d.child(
                                Button::new(("lib-guest-open", n))
                                    .label("Open in the Editor")
                                    .xsmall()
                                    .primary()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_in_editor = Some((dir.clone(), id));
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(div().flex_1())
                        .child(
                            Button::new(("lib-add-guest-file", n))
                                .label("Add a guest's file…")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.add_guest_file(&it, cx);
                                })),
                        ),
                ),
        )
    }

    /// Opens or closes a studio_take's parts (read on a thread the first time).
    pub(super) fn toggle_inside(&mut self, item: &Item, cx: &mut Context<Self>) {
        let id = item.id;
        if !self.inside_open.remove(&id) {
            self.inside_open.insert(id);
            self.read_guests(item, cx);
        }
        if !self.inside.contains_key(&id)
            && let Some(folder) = studio_take_folder(item)
        {
            self.inside.insert(id, None);
            let title = item.title.clone();
            cx.spawn(async move |this, cx| {
                let parts = cx
                    .background_executor()
                    .spawn(async move {
                        let mut parts = Media::studio_take_layout(&folder);
                        for p in parts.iter_mut() {
                            if let Some(m) = &mut p.media {
                                m.item = Some(id);
                                m.name = if m.studio_take.is_some() {
                                    title.clone()
                                } else {
                                    format!("{title} · {}", p.name)
                                };
                            }
                        }
                        parts
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.inside.insert(id, Some(parts));
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// Exports a part's file into a folder the user picks: a copy, or made again where its file
    /// has what viewers didn't see ([`made_alone`]).
    fn export_part(&mut self, part: Part, cx: &mut Context<Self>) {
        let Some(file) = part.file().map(Path::to_path_buf) else { return };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Export here".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dirs))) = picked.await else { return };
            let Some(dir) = dirs.into_iter().next() else { return };
            let ext = file.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let base = part.name.replace(['/', ':', '\\'], "-");
            let out = (1..)
                .map(|n| if n == 1 { dir.join(format!("{base}.{ext}")) } else { dir.join(format!("{base} {n}.{ext}")) })
                .find(|p| !p.exists())
                .unwrap_or_else(|| dir.join(format!("{base}.{ext}")));
            let r = cx
                .background_executor()
                .spawn(async move {
                    match made_alone(&part, &out) {
                        Some(made) => made,
                        None => std::fs::copy(&file, &out).map(|_| out).map_err(|e| e.to_string()),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match r {
                    Ok(p) => format!("Exported {}", p.display()).into(),
                    Err(e) => format!("It couldn't be exported: {e}").into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// The parts list under a studio_take's card.
    pub(super) fn inside_list(&self, dir: &Path, item: &Item, n: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.inside_open.contains(&item.id) {
            return None;
        }
        let Some(parts) = self.inside.get(&item.id).and_then(Option::as_ref) else {
            return Some(
                div()
                    .px_1()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("Reading its parts…")
                    .into_any_element(),
            );
        };
        let mut list = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(tok::border());
        // the finished video first (one a canvas, with several), then everything in it
        let videos: Vec<(String, PathBuf)> = item
            .videos()
            .filter(|f| f.path.exists())
            .map(|f| (f.canvas.clone().unwrap_or_else(|| "Video".into()), f.path.clone()))
            .collect();
        for (k, (name, path)) in videos.iter().enumerate() {
            let (path, title) = (path.clone(), item.title.clone());
            list = list.child(
                div()
                    .id(("lib-video", n * 64 + k))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_1p5()
                    .py_1()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_raised()))
                    .child(ui::icon("play").size(px(13.)).text_color(tok::text()))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(name.clone()))
                    .child(div().flex_none().text_size(px(10.)).text_color(tok::text_tertiary()).child("Finished"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.play_file(path.clone(), title.clone(), cx);
                    })),
            );
        }
        if !videos.is_empty() {
            list = list.child(div().h(px(1.)).mx_1p5().my_0p5().bg(tok::border()));
        }
        for (k, p) in parts.iter().enumerate() {
            let id = n * 64 + k;
            let (send, export) = (p.clone(), p.clone());
            let has_file = p.file().is_some();
            // the take's main picture is its screen unless it recorded none: then its camera
            let camera = p.kind() == Some(lightair_render::sequence::PartKind::Screen)
                && self.host_pictures.get(&item.id).is_some_and(|h| h.1 == 0 && h.0 > 0);
            list = list.child(
                div()
                    .id(("lib-part", id))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_1p5()
                    .py_1()
                    .rounded(px(6.))
                    .hover(|d| d.bg(tok::bg_raised()))
                    .child(
                        ui::icon(if camera { "video" } else { part_icon(p) })
                            .size(px(13.))
                            .text_color(tok::text_secondary()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .child(p.name.clone()),
                    )
                    .child(div().flex_none().text_size(px(10.)).text_color(tok::text_tertiary()).child(if camera {
                        "Camera"
                    } else {
                        p.what()
                    }))
                    .child(
                        ui::icon_button(("lib-part-use", id), "scissors", tok::text_secondary())
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Use in the Editor").build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_parts = Some(vec![send.clone()]);
                                cx.notify();
                            })),
                    )
                    .when(has_file, |d| {
                        d.child(
                            ui::icon_button(("lib-part-exp", id), "download", tok::text_secondary())
                                .tooltip(|w, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new("Export its file…").build(w, cx)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| this.export_part(export.clone(), cx))),
                        )
                    }),
            );
        }
        // its guests' files, cameras lettered after the host's
        let host_cameras = self.host_pictures.get(&item.id).map_or(0, |h| h.0);
        let guests = self.guest_rows(dir, item, n, host_cameras, cx);
        Some(list.child(guests).into_any_element())
    }
}

impl Library {
    /// The search holding this text (the check driver).
    pub(crate) fn check_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.search.update(cx, |s, cx| s.set_value(text, window, cx));
        cx.notify();
    }

    /// For the check driver: the newest recording of the open workspace played, opened in the Editor, or
    /// asked about before it goes to the Trash.
    pub(crate) fn check_newest(&mut self, what: &str, cx: &mut Context<Self>) {
        self.reload(cx);
        let Some(dir) = self.studio.read(cx).workspace_dir() else { return };
        // (`editor <id>`: that item, not the newest)
        let (what, named) = what.split_once(' ').unwrap_or((what, ""));
        let named = serde_json::from_value(named.into()).ok();
        let newest = || self.indexes.get(&dir).and_then(|i| i.newest_first().first().map(|i| i.id));
        let Some(id) = named.or_else(newest) else { return };
        match what {
            "play" => self.play(&dir, id, cx),
            "editor" => self.open_in_editor = Some((dir, id)),
            "trash" => self.confirm_trash = vec![(dir, id)],
            _ => self.confirm_trash.clear(),
        }
        cx.notify();
    }

    /// For the screenshot hook: the newest studio_take's parts shown.
    pub(crate) fn hook_inside(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
        let studio_take = self
            .indexes
            .values()
            .flat_map(|i| i.newest_first().into_iter().cloned().collect::<Vec<_>>())
            .find(|i| i.kind == Kind::StudioTake);
        if let Some(item) = studio_take {
            self.toggle_inside(&item, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    // (not `super::*`: gpui's `test` attribute would shadow the standard one)
    use std::path::Path;

    use lightair_model::Id;
    use lightair_render::sequence::{Media, Part};
    use serde_json::json;

    use super::needs_making;

    /// A video of 10 s of the take in `folder`, as its Library card lists it.
    fn part(folder: &Path, file: &str) -> Part {
        let m: Media = serde_json::from_value(json!({"id": Id::new(), "name": "Part", "kind": "video",
            "path": folder.join(file), "duration_ms": 10_000, "width": 640, "height": 360}))
        .unwrap();
        Part::of(m)
    }

    /// The export itself isn't made here (it needs an encoder): only that the file isn't copied.
    #[test]
    fn a_parts_file_is_never_copied_out_as_it_is_when_it_has_what_viewers_didnt_see() {
        let folder = std::env::temp_dir().join(format!("lightair-part-{}.lightair-raw", Id::new()));
        std::fs::create_dir_all(&folder).unwrap();
        let blur = json!([{"at_ms": 0, "on": true, "settings": {}}, {"at_ms": 500, "on": false, "settings": {}}]);
        let take = json!({"video": [{"file": "Game.mp4"}, {"file": "Cam.mp4", "face_blur": blur},
                                    {"file": "Late.mp4", "start_ms": 60_000}]});
        std::fs::write(folder.join("take.json"), take.to_string()).unwrap();
        let made = |file: &str| needs_making(&part(&folder, file));
        let before = (made("Game.mp4"), made("Cam.mp4"), made("Chat.slot"));
        std::fs::write(folder.join("privacy.json"), r#"{"cuts": [{"from_ms": 2000, "to_ms": 3000}]}"#).unwrap();
        let after = (made("Game.mp4"), made("Late.mp4"));
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(before, (false, true, true), "as recorded; blurred live; a place in a shared video");
        assert_eq!(after, (true, false), "under a cut; begun after it");
    }
}
