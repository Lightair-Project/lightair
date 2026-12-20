//! A take's look in the inspector (Screen tab): the frame around the picture (padding, inset,
//! corners, shadow), its backdrop, and how the pointer and the zoom camera behave. Saved with
//! the take (`change_look`), so previews and exports draw it the same.

use super::looks::{label, label_hint, with_hint};
use super::*;

/// A look kept to reuse on other takes: how the take's frame, pointer and zoom camera are set.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SavedLook {
    name: String,
    look: lightair_render::edit::Look,
    pointer: lightair_render::edit::Pointer,
    zoom_feel: lightair_render::edit::ZoomFeel,
    /// What's behind the screen (a take's backdrop: a background, as a canvas's is).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backdrop: Option<lightair_render::sequence::Background>,
    /// How the take's camera is arranged (its layouts' style), when it had layouts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    camera: Option<lightair_render::edit::CamStyle>,
}

thread_local! {
    /// The saved looks read from their folder, until one is saved or deleted.
    static SAVED: std::cell::RefCell<Option<Vec<(std::path::PathBuf, SavedLook)>>> = const { std::cell::RefCell::new(None) };
}

fn saved_dir() -> std::path::PathBuf {
    lightair_platform::paths::data_dir().join("take-looks")
}

fn saved_looks() -> Vec<(std::path::PathBuf, SavedLook)> {
    SAVED.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| {
                let mut v: Vec<_> = std::fs::read_dir(saved_dir())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        let l: SavedLook = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
                        Some((p, l))
                    })
                    .collect();
                v.sort_by(|a, b| a.0.cmp(&b.0));
                v
            })
            .clone()
    })
}

/// The computer's wallpapers: picture files in the system's folder, by name.
fn wallpapers() -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir("/System/Library/Desktop Pictures")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| ["heic", "jpg", "jpeg", "png"].contains(&e.to_string_lossy().to_lowercase().as_str()))
        })
        .collect();
    v.sort();
    v
}

impl EditSession {
    /// A picture put behind the take (copied into the take's own folder first, so it stays with
    /// it), or taken away (`None`).
    fn set_picture(&mut self, media: Id, from: Option<std::path::PathBuf>, cx: &mut Context<Self>) {
        let Some(m) = self.medium(media).cloned() else { return };
        let dir = m
            .look
            .clone()
            .or_else(|| m.studio_take.as_ref().map(|t| t.join("edit.json")))
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        let kept = match (from, dir) {
            (Some(src), Some(dir)) => {
                let _ = std::fs::create_dir_all(&dir);
                let to = dir.join(format!(
                    "backdrop.{}",
                    src.extension().map_or("png".into(), |e| e.to_string_lossy().into_owned())
                ));
                if std::fs::copy(&src, &to).is_err() {
                    return;
                }
                Some(to.to_string_lossy().into_owned())
            }
            _ => None,
        };
        self.change_look(
            media,
            move |e| e.set_backdrop(kept.map(|path| lightair_render::sequence::Background::Picture { path })),
            cx,
        );
    }

    /// A labelled percent field, a fraction `v` shown as 0–100.
    #[allow(clippy::too_many_arguments)]
    fn percent(
        &self,
        id: &'static str,
        name: &'static str,
        v: f32,
        range: (f32, f32),
        step: f32,
        tip: &'static str,
        apply: impl Fn(&mut Edit, f32) + Clone + 'static,
        mid: Id,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = format!("{:.1}%", v * 100.0);
        let row = self.number(
            SharedString::from(id),
            name,
            v * 100.0,
            text,
            step,
            0.1,
            None,
            std::rc::Rc::new(move |this: &mut Self, x: f32, cx: &mut Context<Self>| {
                let a = apply.clone();
                this.change_look(mid, move |e| a(e, (x / 100.0).clamp(range.0, range.1)), cx)
            }),
            cx,
        );
        with_hint(row, tip)
    }

    pub(super) fn fold(&self, id: &'static str, title: &'static str, summary: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.look_open.contains(id);
        div()
            .id(SharedString::from(format!("ed-fold-{id}")))
            .mt_2()
            .pt_3()
            .border_t_1()
            .border_color(tok::border())
            .flex()
            .items_center()
            .gap_1p5()
            .cursor_pointer()
            .child(
                ui::icon(if open { "chevron-down" } else { "chevron-right" })
                    .size(px(12.))
                    .text_color(tok::text_tertiary()),
            )
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child(title))
            .when(!open, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(11.5))
                        .text_color(tok::text_tertiary())
                        .child(summary),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.look_open.remove(id) {
                    this.look_open.insert(id);
                }
                cx.notify();
            }))
    }

    /// The Screen tab of a take.
    pub(super) fn take_look_section(&self, m: &Media, mut body: Div, cx: &mut Context<Self>) -> Div {
        let look = self.look_of(m);
        let mid = m.id;
        let l = look.look;
        let backdrop = look.backdrop_now();
        let none = backdrop.is_none();
        // the screen backdrops are the canvases' gradients (one set: `Background::SCREEN`)
        let shown = backdrop.as_ref().and_then(|b| b.preset_name());
        let mut sw = div().flex().flex_wrap().gap_1p5().child(
            div()
                .id("ed-bd-none")
                .flex()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(px(6.))
                .border_2()
                .border_color(if none { tok::accent_primary() } else { tok::border() })
                .bg(tok::bg_app())
                .cursor_pointer()
                .child(ui::icon("ban").size(px(13.)).text_color(tok::text_tertiary()))
                .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new("No backdrop").build(w, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.change_look(mid, |e| e.set_backdrop(None), cx))),
        );
        for (n, name) in lightair_render::sequence::Background::SCREEN.iter().enumerate() {
            let on = shown == Some(*name);
            let middle = lightair_render::sequence::Background::preset(name)
                .and_then(|g| g.stops.get(g.stops.len() / 2).map(|s| s.1))
                .unwrap_or(0x333333);
            sw = sw.child(
                div()
                    .id(("ed-bd", n))
                    .size(px(26.))
                    .rounded(px(6.))
                    .border_2()
                    .border_color(if on { tok::accent_primary() } else { tok::bg_panel() })
                    .bg(rgb(middle))
                    .cursor_pointer()
                    .tooltip(ui::tip(*name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_look(mid, |e| e.set_backdrop(lightair_render::sequence::Background::of_screen_backdrop(n as i64)), cx)
                    })),
            );
        }
        let p = look.pointer;
        let f = look.zoom_feel;
        let pointer_summary = if p.hidden {
            "Hidden".to_string()
        } else {
            let size = match (p.size * 10.0).round() as i32 {
                ..=12 => "Small",
                13..=19 => "Medium",
                _ => "Large",
            };
            let stretches = look.pointer_hidden.len();
            format!(
                "{size} · smoothing {:.0}%{}{}",
                p.smoothing * 100.0,
                if p.idle_hide { " · hides when idle" } else { "" },
                match stretches {
                    0 => String::new(),
                    1 => " · hidden for 1 stretch".to_string(),
                    n => format!(" · hidden for {n} stretches"),
                }
            )
        };
        let zoom_summary = format!(
            "{} · {}{}",
            if f.instant { "Instant".to_string() } else { format!("{:.1}×", f.speed) },
            if f.ease == 1 { "Springy" } else { "Smooth" },
            if f.camera_shrink { " · Camera shrinks" } else { "" }
        );
        let pointer_body = {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(self.chips(
                    "ed-ps",
                    &[("Pointer", 0i64), ("Dot", 1), ("Ring", 2), ("Hidden", -1)],
                    if p.hidden { -1 } else { p.style },
                    move |this, v, cx| {
                        this.change_look(
                            mid,
                            |e| {
                                e.pointer.hidden = v < 0;
                                if v >= 0 {
                                    e.pointer.style = v;
                                }
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .child(self.chips(
                    "ed-psize",
                    &[("Small", 10), ("Medium", 15), ("Large", 25)],
                    (p.size * 10.0).round() as i32,
                    move |this, v, cx| this.change_look(mid, |e| e.pointer.size = v as f32 / 10.0, cx),
                    cx,
                ))
                .child(self.percent(
                    "ed-psmooth",
                    "Smoothing",
                    p.smoothing,
                    (0.0, 1.0),
                    0.5,
                    "Rounds off small hand shakes. Higher feels floatier.",
                    |e, v| e.pointer.smoothing = v,
                    mid,
                    cx,
                ))
                .child(with_hint(
                    div().text_size(px(12.)).text_color(tok::text_secondary()).child("Hide when idle"),
                    "Fade the pointer out after it has been still for a couple of seconds.",
                ))
                .child(self.chips(
                    "ed-pidle",
                    &[("Off", false), ("On", true)],
                    p.idle_hide,
                    move |this, v, cx| this.change_look(mid, |e| e.pointer.idle_hide = v, cx),
                    cx,
                ))
                .child(with_hint(
                    div().text_size(px(12.)).text_color(tok::text_secondary()).child("While typing"),
                    "Hide the pointer while keys are pressed, until it moves again.",
                ))
                .child(self.chips(
                    "ed-ptype",
                    &[("Show", false), ("Hide", true)],
                    p.hide_typing,
                    move |this, v, cx| this.change_look(mid, |e| e.pointer.hide_typing = v, cx),
                    cx,
                ))
                .when(!look.pointer_hidden.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().text_size(px(12.)).text_color(tok::text_secondary()).child(match look.pointer_hidden.len() {
                                1 => "Hidden for 1 stretch".to_string(),
                                n => format!("Hidden for {n} stretches"),
                            }))
                            .child(Button::new("ed-pointer-show-all").label("Show all").xsmall().outline().on_click(cx.listener(
                                move |this, _, _, cx| this.show_all_pointer(mid, cx),
                            ))),
                    )
                })
                .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Clicks"))
                .child(self.chips(
                    "ed-clicks",
                    &[("None", 0i64), ("Circle", 1), ("Ripple", 2)],
                    p.clicks,
                    move |this, v, cx| this.change_look(mid, |e| e.pointer.clicks = v, cx),
                    cx,
                ))
        };
        let picture_name = match &backdrop {
            Some(lightair_render::sequence::Background::Picture { path }) => {
                std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned())
            }
            _ => None,
        };
        let picture_summary = picture_name.clone().unwrap_or_else(|| "None".into());
        let picture_body = {
            let mut list = div().flex().flex_col().gap_1().max_h(px(160.)).overflow_y_hidden();
            for (n, path) in wallpapers().into_iter().enumerate() {
                let name = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
                list = list.child(
                    div()
                        .id(("ed-wall", n))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .flex_none()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.bg(tok::bg_panel()).text_color(tok::text()))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_picture(mid, Some(path.clone()), cx))),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .child(Button::new("ed-pic-choose").label("Choose a picture…").xsmall().outline().on_click(
                            cx.listener(move |_, _, window, cx| {
                                let picked = cx.prompt_for_paths(PathPromptOptions {
                                    files: true,
                                    directories: false,
                                    multiple: false,
                                    prompt: Some("Choose".into()),
                                });
                                cx.spawn_in(window, async move |this_weak, cx| {
                                    if let Ok(Ok(Some(paths))) = picked.await
                                        && let Some(p) = paths.into_iter().next()
                                    {
                                        let _ =
                                            this_weak.update_in(cx, |this, _, cx| this.set_picture(mid, Some(p), cx));
                                    }
                                })
                                .detach();
                            }),
                        ))
                        .when(picture_name.is_some(), |d| {
                            d.child(
                                Button::new("ed-pic-none")
                                    .label("Remove")
                                    .xsmall()
                                    .outline()
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_picture(mid, None, cx))),
                            )
                        }),
                )
                .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Wallpapers"))
                .child(list)
        };
        let shutter_row = div().child(with_hint(
            self.number(
                SharedString::from("ed-shutter"),
                "Shutter",
                l.shutter,
                format!("{:.0}°", l.shutter),
                1.0,
                5.0,
                Some(180.0),
                std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                    this.change_look(mid, |e| e.look.shutter = v.clamp(0.0, 360.0), cx)
                }),
                cx,
            ),
            "How long the shutter stays open for each frame, in degrees. 180° is the film look; 360° is the most blur; 0° is none.",
        ));
        let zoom_body = {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(with_hint(
                    self.number(
                        SharedString::from("ed-zspeed"),
                        "Speed",
                        f.speed,
                        format!("{:.1}×", f.speed),
                        0.02,
                        0.1,
                        Some(1.0),
                        std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            this.change_look(mid, |e| e.zoom_feel.speed = v.clamp(0.4, 2.5), cx)
                        }),
                        cx,
                    ),
                    "How fast the picture zooms in and out and moves between places.",
                ))
                .child(self.chips(
                    "ed-zease",
                    &[("Smooth", 0i64), ("Springy", 1)],
                    f.ease,
                    move |this, v, cx| this.change_look(mid, |e| e.zoom_feel.ease = v, cx),
                    cx,
                ))
                .child(with_hint(
                    div().text_size(px(12.)).text_color(tok::text_secondary()).child("Cut"),
                    "Zooms jump straight to their view, with no move.",
                ))
                .child(self.chips(
                    "ed-zinstant",
                    &[("Glide", false), ("Instant", true)],
                    f.instant,
                    move |this, v, cx| this.change_look(mid, |e| e.zoom_feel.instant = v, cx),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(28.))
                        .child(
                            with_hint(
                                div().text_size(px(12.)).text_color(tok::text_secondary()).child("Camera shrinks while zoomed"),
                                "When zoomed in, the camera bubble gets smaller so it does not cover the zoomed picture.",
                            )
                            .flex_1(),
                        )
                        .child(ui::switch_small("ed-zshrink", f.camera_shrink).on_click(cx.listener(move |this, _, _, cx| {
                            this.change_look(mid, |e| e.zoom_feel.camera_shrink = !e.zoom_feel.camera_shrink, cx)
                        }))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(28.))
                        .child(
                            with_hint(
                                div().text_size(px(12.)).text_color(tok::text_secondary()).child("Motion blur"),
                                "Blurs fast zooms and pointer moves the way a film camera does. Nothing changes while the picture is still.",
                            )
                            .flex_1(),
                        )
                        .child(ui::switch_small("ed-zblur", l.motion_blur).on_click(cx.listener(move |this, _, _, cx| {
                            this.change_look(mid, |e| e.look.motion_blur = !e.look.motion_blur, cx)
                        }))),
                )
                .child(ui::motion::reveal("ed-zshutter", 6., l.motion_blur, move || shutter_row))
        };
        let mut saved_rows = div().flex().flex_col().gap_1();
        for (n, (path, saved)) in saved_looks().into_iter().enumerate() {
            let (apply, delete) = (saved.clone(), path.clone());
            saved_rows = saved_rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(("ed-saved-look", n))
                            .flex_1()
                            .min_w_0()
                            .h(px(26.))
                            .px_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(6.))
                            .bg(tok::bg_app())
                            .border_1()
                            .border_color(tok::border())
                            .cursor_pointer()
                            .hover(|d| d.border_color(tok::border_strong()))
                            .child(
                                div().size(px(10.)).rounded_full().bg(saved
                                    .backdrop
                                    .clone()
                                    .or_else(|| lightair_render::sequence::Background::of_screen_backdrop(saved.look.backdrop))
                                    .and_then(|b| b.gradient())
                                    .and_then(|g| g.stops.get(g.stops.len() / 2).map(|s| rgb(s.1).into()))
                                    .unwrap_or(tok::bg_panel())),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(tok::text())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(saved.name.clone()),
                            )
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Use this look on the take").build(w, cx)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let a = apply.clone();
                                this.change_look(
                                    mid,
                                    move |e| {
                                        let backdrop = a.backdrop.clone().or_else(|| {
                                            lightair_render::sequence::Background::of_screen_backdrop(a.look.backdrop)
                                        });
                                        e.look = a.look;
                                        e.pointer = a.pointer;
                                        e.zoom_feel = a.zoom_feel;
                                        e.set_backdrop(backdrop);
                                    },
                                    cx,
                                );
                                // the camera's layouts over the take take its style
                                if let Some(style) = a.camera {
                                    let spans = this.spans_of(mid);
                                    this.change(
                                        |s| {
                                            for l in s.layouts.iter_mut().filter(|l| {
                                                spans.iter().any(|(x, y)| l.start_ms < *y && *x < l.end_ms)
                                            }) {
                                                l.style = style;
                                            }
                                        },
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        ui::icon_button(("ed-saved-del", n), "x", tok::text_tertiary())
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Delete this look").build(w, cx)
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let _ = std::fs::remove_file(&delete);
                                SAVED.with(|c| *c.borrow_mut() = None);
                                cx.notify();
                            })),
                    ),
            );
        }
        saved_rows = saved_rows.child(
            Button::new("ed-save-look").label("Save current look").icon(ui::icon("plus")).xsmall().outline().on_click(
                cx.listener(move |this, _, _, cx| {
                    let e = this.medium(mid).map(|m| this.look_of(m));
                    let Some(e) = e else { return };
                    let count = saved_looks().len();
                    // the style of the first layout over the take
                    let spans = this.spans_of(mid);
                    let camera = this.seq().and_then(|s| {
                        s.layouts.iter().find(|l| spans.iter().any(|(x, y)| l.start_ms < *y && *x < l.end_ms)).map(|l| l.style)
                    });
                    let saved = SavedLook {
                        name: format!("Look {}", count + 1),
                        look: e.look,
                        pointer: e.pointer,
                        zoom_feel: e.zoom_feel,
                        backdrop: e.backdrop_now(),
                        camera,
                    };
                    let _ = std::fs::create_dir_all(saved_dir());
                    let stamp =
                        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
                    if let Ok(b) = serde_json::to_vec_pretty(&saved) {
                        let _ = std::fs::write(saved_dir().join(format!("{stamp}.json")), b);
                    }
                    SAVED.with(|c| *c.borrow_mut() = None);
                    cx.notify();
                }),
            ),
        );
        body = body
            .child(label("LOOKS"))
            .child(saved_rows)
            .child(label("BACKDROP"))
            .child(sw)
            .child(label("FRAME"))
            .child(self.percent("ed-padn", "Padding", l.padding, (0.0, 0.25), 0.1, "Space around the take, as a share of the picture's height.", |e, v| e.look.padding = v, mid, cx))
            .child(self.percent("ed-inset", "Inset", l.inset, (0.0, 0.1), 0.05, "Space between the take and its frame edge. The background shows through.", |e, v| e.look.inset = v, mid, cx))
            .child(self.percent("ed-corners", "Corners", l.radius, (0.0, 0.1), 0.05, "How round the take's corners are, as a share of its short side. Needs space around it (padding or inset).", |e, v| e.look.radius = v, mid, cx))
            .child(self.percent("ed-shadow", "Shadow", l.shadow, (0.0, 1.0), 0.5, "The shadow under the take. Shows over a backdrop.", |e, v| e.look.shadow = v, mid, cx))
            .child(self.fold("picture", "Wallpaper and picture", picture_summary, cx))
            .child(ui::motion::reveal("ed-look-picture", 8., self.look_open.contains("picture"), move || picture_body))
            .child(self.fold("pointer", "Pointer", pointer_summary, cx))
            .child(ui::motion::reveal("ed-look-pointer", 8., self.look_open.contains("pointer"), move || pointer_body))
            .child(self.fold("zoom", "Zoom", zoom_summary, cx))
            .child(ui::motion::reveal("ed-look-zoom", 8., self.look_open.contains("zoom"), move || zoom_body))
            .child(label_hint("ZOOMS", "Automatic zooms are made from the clicks and typing in the take. Change or add zooms on the zoom track."))
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(match self.zooms_over(mid) {
                1 => "1 zoom over it, on the zoom track".to_string(),
                n => format!("{n} zooms over it, on the zoom track"),
            }))
            .child(Button::new("ed-autozoom").label("Automatic zooms").icon(ui::icon("sparkles")).xsmall().outline().on_click(cx.listener(move |this, _, _, cx| {
                let Some(m) = this.medium(mid).cloned() else { return };
                let Some(log) = m.studio_take.as_ref().and_then(|t| lightair_store::input_log::Log::read(&t.join("input.bin")).ok()) else { return };
                let auto = zoom::auto(&log, m.duration_ms);
                let spans = this.spans_of(mid);
                this.zoom_sel = None;
                // the automatic ones over it replaced; they go onto the track
                this.change(|s| {
                    s.zooms.retain(|z| !(z.auto && spans.iter().any(|(a, b)| z.start_ms < *b && *a < z.end_ms)));
                    if let Some(m) = s.media.iter_mut().find(|x| x.id == mid) {
                        m.zooms = Some(auto);
                    }
                    s.absorb_take_zooms();
                }, cx)
            })));
        body
    }
}
