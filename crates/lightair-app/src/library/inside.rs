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

/// A guest's own files in a raw recording (`<folder>/guests/<key>/`): who, and each file with
/// what it is, its size and when it was written last.
#[derive(Clone, Debug)]
pub(super) struct GuestFiles {
    pub key: String,
    pub files: Vec<(PathBuf, bool, u64, Option<std::time::SystemTime>)>,
}

/// Reads a raw recording's guests' files (on a thread: the disk).
fn read_guest_files(folder: &Path) -> Vec<GuestFiles> {
    let Ok(dirs) = std::fs::read_dir(folder.join("guests")) else { return Vec::new() };
    let mut out: Vec<GuestFiles> = dirs
        .flatten()
        .filter(|d| d.path().is_dir())
        .map(|d| {
            let mut files: Vec<(PathBuf, bool, u64, Option<std::time::SystemTime>)> = std::fs::read_dir(d.path())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|f| {
                    let p = f.path();
                    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
                    let video = match ext.as_str() {
                        "webm" | "mp4" | "mkv" | "mov" => true,
                        "wav" | "m4a" | "ogg" => false,
                        _ => return None,
                    };
                    let m = f.metadata().ok()?;
                    Some((p, video, m.len(), m.modified().ok()))
                })
                .collect();
            files.sort_by_key(|f| !f.1);
            GuestFiles { key: d.file_name().to_string_lossy().into_owned(), files }
        })
        .collect();
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

impl Library {
    /// Reads a raw recording's guests' files again (they fill in after the show).
    fn read_guests(&mut self, item: &Item, cx: &mut Context<Self>) {
        let Some(folder) = studio_take_folder(item) else { return };
        let id = item.id;
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async move { read_guest_files(&folder) }).await;
            let _ = this.update(cx, |this, cx| {
                this.guest_files.insert(id, found);
                cx.notify();
            });
        })
        .detach();
    }

    /// Add a guest's file…: one they sent another way (Download my recording), copied into the
    /// recording's guests' folder beside the others.
    fn add_guest_file(&mut self, item: &Item, cx: &mut Context<Self>) {
        let Some(folder) = studio_take_folder(item) else { return };
        let item = item.clone();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(files))) = picked.await else { return };
            let r = cx
                .background_executor()
                .spawn(async move {
                    let dir = folder.join("guests").join("added");
                    std::fs::create_dir_all(&dir)?;
                    for f in files {
                        if let Some(name) = f.file_name() {
                            std::fs::copy(&f, dir.join(name))?;
                        }
                    }
                    Ok::<_, std::io::Error>(())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = r {
                    this.note = Some(format!("The file couldn't be added: {e}").into());
                }
                this.read_guests(&item, cx);
            });
        })
        .detach();
    }

    /// The guests' files under a raw recording's parts: each file, how far it's come while it's
    /// still coming, when it arrived once it has; Add a guest's file….
    fn guest_rows(&self, item: &Item, n: usize, cx: &mut Context<Self>) -> Option<Div> {
        let guests = self.guest_files.get(&item.id)?;
        let rec = format!("raw-{}", item.started_ms);
        let mut col = div().flex().flex_col().gap_0p5().pt_1().mt_1().border_t_1().border_color(tok::border());
        for (g, guest) in guests.iter().enumerate() {
            let name = crate::shell::guests::store::person(&guest.key)
                .map(|p| p.name)
                .unwrap_or_else(|| if guest.key == "added" { "Added by hand".into() } else { "Guest".into() });
            // still coming: how far, as the guest's page says
            let coming = crate::shell::guests::Facts::of(&guest.key).upload.filter(|u| u.rec == rec && !u.complete);
            let f = coming.as_ref().map(|u| if u.total > 0 { (u.here as f64 / u.total as f64) as f32 } else { 0.0 });
            let mut files = guest.files.clone();
            if files.is_empty() && coming.is_some() {
                files.push((PathBuf::new(), true, 0, None));
            }
            for (k, (_, video, _, at)) in files.iter().enumerate() {
                let id = n * 4096 + g * 64 + k;
                let arrived = at.map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%H:%M").to_string());
                col =
                    col.child(
                        div()
                            .id(("lib-guest-file", id))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_1p5()
                            .py_1()
                            .when_some(arrived.clone(), |d, a| d.tooltip(ui::tip(format!("Arrived at {a}"))))
                            .child(
                                ui::icon(if *video { "video" } else { "audio-lines" })
                                    .size(px(13.))
                                    .text_color(tok::text_secondary()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(44.))
                                    .text_size(px(11.))
                                    .text_color(tok::text_tertiary())
                                    .child(if *video { "Camera" } else { "Voice" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .child(name.clone()),
                            )
                            .child(match f {
                                Some(f) => div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div().w(px(40.)).h(px(3.)).rounded_full().bg(tok::border_strong()).child(
                                            div().h_full().w(relative(f)).rounded_full().bg(tok::text_secondary()),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(crate::ui::MONO)
                                            .text_color(tok::text_secondary())
                                            .child(format!("{:.0}%", f * 100.0)),
                                    ),
                                None => div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .font_family(crate::ui::MONO)
                                            .text_color(tok::text_tertiary())
                                            .child(arrived.clone().unwrap_or_default()),
                                    )
                                    .child(ui::icon("check").size(px(11.)).text_color(tok::ok())),
                            }),
                    );
            }
        }
        let it = item.clone();
        col = col.child(div().flex().justify_end().child(
            Button::new(("lib-add-guest-file", n)).label("Add a guest's file…").xsmall().ghost().on_click(cx.listener(
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.add_guest_file(&it, cx);
                },
            )),
        ));
        Some(col)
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

    /// Copies a part's file into a folder the user picks.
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
            let r = cx.background_executor().spawn(async move { std::fs::copy(&file, &out).map(|_| out) }).await;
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
    pub(super) fn inside_list(&self, item: &Item, n: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.inside_open.contains(&item.id) {
            return None;
        }
        let Some(parts) = self.inside.get(&item.id).and_then(Option::as_ref) else {
            return Some(
                div()
                    .px_1()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("Reading the take…")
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
        for (k, p) in parts.iter().enumerate() {
            let id = n * 64 + k;
            let (send, export) = (p.clone(), p.clone());
            let has_file = p.file().is_some();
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
                    .child(ui::icon(part_icon(p)).size(px(13.)).text_color(tok::text_secondary()))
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
                    .child(div().flex_none().text_size(px(10.)).text_color(tok::text_tertiary()).child(p.what()))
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
        Some(list.children(self.guest_rows(item, n, cx)).into_any_element())
    }
}

impl Library {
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
