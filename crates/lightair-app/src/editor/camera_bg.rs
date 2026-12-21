//! A take camera's background in the inspector (Video tab, under *Take's camera*;
//! docs/plans/screen-studio-leftovers.md, SS2-4): None, Blur or Remove, kept with the clip and
//! carried over from the Studio's camera effect when a take stops. The clip is studied once on
//! a thread for where the person is in each frame (its progress shown, cancellable); the mattes
//! are kept in the cache (`lightair_render::matte`), so the player and the export only read
//! them. Named *Camera background* so it isn't taken for the canvas's Background.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lightair_render::cam_background::Look;
use lightair_render::matte;
use lightair_render::sequence::{CamBackground, Clip};

use super::looks::with_hint;
use super::*;

/// A clip being studied.
struct Job {
    progress: f32,
    stop: Arc<AtomicBool>,
}

/// The studies going on, the clips that couldn't be studied (why), and what each take's
/// camera had in the Studio (read from its `take.json` once).
#[derive(Default)]
pub(super) struct CameraBg {
    jobs: HashMap<Id, Job>,
    failed: HashMap<Id, String>,
    studio: RefCell<HashMap<Id, Option<CamBackground>>>,
}

impl EditSession {
    /// What the Studio's camera effect was when the take of `m` stopped (its `take.json`).
    fn studio_background(&self, m: &Media) -> Option<CamBackground> {
        if let Some(b) = self.camera_bg.studio.borrow().get(&m.id) {
            return b.clone();
        }
        let file = m.path.file_name().map(|n| n.to_string_lossy().into_owned());
        let found = m.path.parent().map(|d| d.join("take.json")).and_then(|t| std::fs::read(t).ok()).and_then(|b| {
            let take: serde_json::Value = serde_json::from_slice(&b).ok()?;
            let entry = take["video"].as_array()?.iter().find(|v| v["file"].as_str() == file.as_deref())?.clone();
            CamBackground::of_take(&entry)
        });
        self.camera_bg.studio.borrow_mut().insert(m.id, found.clone());
        found
    }

    fn change_camera_bg(&mut self, clip: Id, f: impl FnOnce(&mut Look), cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    f(&mut c.background.get_or_insert_with(CamBackground::default).look);
                }
            },
            cx,
        );
        self.want_camera_studies(cx);
    }

    /// Camera clips whose background is on and not studied yet get studied (found in the cache
    /// when it has them).
    pub(super) fn want_camera_studies(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<Id> = self
            .seq()
            .map(|s| {
                s.tracks
                    .iter()
                    .flat_map(|t| &t.clips)
                    .filter(|c| c.background.as_ref().is_some_and(|b| b.look.on()))
                    .filter(|c| !self.camera_bg.jobs.contains_key(&c.id) && !self.camera_bg.failed.contains_key(&c.id))
                    .filter(|c| self.medium(c.media).is_some_and(|m| !matte::studied(c, m)))
                    .map(|c| c.id)
                    .collect()
            })
            .unwrap_or_default();
        for clip in wanted {
            self.study_camera(clip, cx);
        }
    }

    /// The clip's stretch studied on a thread (or found in the cache).
    fn study_camera(&mut self, clip: Id, cx: &mut Context<Self>) {
        let Some(c) = self.seq().and_then(|s| s.clip(clip)).cloned() else { return };
        let Some(m) = self.medium(c.media).cloned() else { return };
        if self.camera_bg.jobs.contains_key(&clip) {
            return;
        }
        // the whole file, so a trim never needs a new study
        let range = (0, m.duration_ms.max(c.out_ms));
        // as Live finds the person, unless the clip's background asks for the careful matte
        let mode = c.background.as_ref().map_or(matte::Mode::Live(1), |b| matte::Mode::of(&b.look));
        if matte::file_for(&m, range, mode).is_file() {
            self.take_camera_studied(clip, Ok(range), cx);
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.camera_bg.jobs.insert(clip, Job { progress: 0.0, stop: stop.clone() });
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut shown = 0u32;
            let r = matte::analyse(&m, range, mode, |f| {
                let pct = (f * 100.0) as u32;
                if pct > shown {
                    shown = pct;
                    let _ = tx.send(Done::CameraStudying(clip, f));
                }
                !stop.load(Ordering::Relaxed)
            });
            let r = match r {
                _ if stop.load(Ordering::Relaxed) => Err(String::new()),
                Ok(_) => Ok(range),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Done::CameraStudied(clip, r));
        });
        cx.notify();
    }

    pub(super) fn take_camera_studying(&mut self, clip: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(j) = self.camera_bg.jobs.get_mut(&clip) {
            j.progress = f;
            cx.notify();
        }
    }

    /// A study finished: the clip uses it, or why it couldn't (empty: it was stopped).
    pub(super) fn take_camera_studied(&mut self, clip: Id, r: Result<(u64, u64), String>, cx: &mut Context<Self>) {
        self.camera_bg.jobs.remove(&clip);
        match r {
            Ok(range) => {
                self.change(
                    |s| {
                        if let Some(b) = s.clip_mut(clip).and_then(|c| c.background.as_mut()) {
                            b.analysed = Some(range);
                        }
                    },
                    cx,
                );
            }
            Err(why) if why.is_empty() => {}
            Err(why) => {
                self.camera_bg.failed.insert(clip, why);
            }
        }
        cx.notify();
    }

    fn stop_camera_study(&mut self, clip: Id, cx: &mut Context<Self>) {
        if let Some(j) = self.camera_bg.jobs.remove(&clip) {
            j.stop.store(true, Ordering::Relaxed);
        }
        self.change_camera_bg(clip, |l| l.mode = 0, cx);
    }

    /// The Camera background section of a take camera's Video tab.
    pub(super) fn camera_bg_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let Some(m) = self.medium(c.media) else { return body };
        // (any video clip: it's an effect, editor/fx_inspector)
        if c.content.is_some() || c.adjustment || m.kind != MediaKind::Video {
            return body;
        }
        let cid = c.id;
        let now = c.background.as_ref().map(|b| b.look.clone()).unwrap_or_default();
        // (the Studio's Replace, a colour or a picture behind, carried over: shown as its own chip)
        let replaced = now.mode == 3 || now.mode == 4;
        let mut kinds = vec![("None", 0u32), ("Blur", 1), ("Remove", 2)];
        if replaced {
            kinds.push(("Replace", now.mode));
        }
        let chips = self.segmented(
            SharedString::from("ed-cambg-kind"),
            &kinds,
            now.mode,
            move |this, v, cx| this.change_camera_bg(cid, |l| l.mode = v, cx),
            cx,
        );
        let head = div().mt_2().pt_3().border_t_1().border_color(tok::border()).child(with_hint(
            div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child("Camera background"),
            "Blur softens what is behind you. Remove cuts you out so the screen shows around you. Both are kept with the take and can be changed any time.",
        ));
        let mut rows = div().flex().flex_col().gap_1().child(chips);
        match now.mode {
            1 => {
                rows = rows.child(with_hint(
                    self.number(
                        "ed-cambg-strength".into(),
                        "Strength",
                        now.blur,
                        format!("{:.0}%", now.blur),
                        1.0 / 6.0,
                        1.0,
                        Some(60.0),
                        std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            this.change_camera_bg(cid, |l| l.blur = v.clamp(0.0, 100.0), cx)
                        }),
                        cx,
                    ),
                    "How much the background is blurred.",
                ))
            }
            2 => {
                rows = rows.child(with_hint(
                    self.number(
                        "ed-cambg-soft".into(),
                        "Softness",
                        now.feather,
                        format!("{:.0}%", now.feather),
                        1.0 / 6.0,
                        1.0,
                        Some(30.0),
                        std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            this.change_camera_bg(cid, |l| l.feather = v.clamp(0.0, 100.0), cx)
                        }),
                        cx,
                    ),
                    "Feathers the edge of the cutout. Higher hides rough hair and fingers.",
                ))
            }
            _ => {}
        }
        if now.on() {
            // as Live found the person, unless asked for the careful matte
            let refine = self.segmented(
                SharedString::from("ed-cambg-refine"),
                &[("Off", false), ("On", true)],
                now.refine,
                move |this, v, cx| this.change_camera_bg(cid, |l| l.refine = v, cx),
                cx,
            );
            rows = rows.child(with_hint(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(76.)).text_size(px(12.)).text_color(tok::text_secondary()).child("Refine edges"))
                    .child(refine),
                "Off, the person is found as Live found them, so the take looks as it did live. On, the Editor studies the camera more carefully: steadier, with edges snapped to hair.",
            ));
        }
        let words = |t: String| div().flex_1().min_w_0().text_size(px(11.5)).text_color(tok::text_secondary()).child(t);
        let bar = div().flex().items_center().gap_2().min_h(px(28.)).px_2().py_1().rounded(px(6.)).bg(tok::bg_app());
        if let Some(j) = self.camera_bg.jobs.get(&cid) {
            let f = j.progress.clamp(0.0, 1.0);
            rows = rows.child(
                bar.child(div().flex_none().text_size(px(12.)).text_color(tok::text()).child("Finding the person"))
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.))
                            .rounded_full()
                            .bg(tok::border())
                            .child(div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(f))),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(32.))
                            .flex()
                            .justify_end()
                            .font_family(ui::MONO)
                            .text_size(px(11.))
                            .text_color(tok::text_secondary())
                            .child(format!("{:.0}%", f * 100.0)),
                    )
                    .child(
                        Button::new("ed-cambg-cancel")
                            .label("Cancel")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, _, cx| this.stop_camera_study(cid, cx))),
                    ),
            );
        } else if let Some(why) = self.camera_bg.failed.get(&cid) {
            rows = rows.child(
                bar.child(ui::icon("triangle-alert").size(px(13.)).text_color(tok::warn()))
                    .child(words(why.clone()))
                    .child(Button::new("ed-cambg-retry").label("Try again").xsmall().outline().on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.camera_bg.failed.remove(&cid);
                            this.study_camera(cid, cx);
                        },
                    ))),
            );
        }
        // what the Studio had, when it differs (one line, only when there's something to do)
        if let Some(studio) = self.studio_background(m) {
            let same = studio.look == now;
            let row = div().flex().items_center().gap_2().min_h(px(24.));
            rows = rows.child(if same {
                row.child(ui::icon("check").size(px(12.)).text_color(tok::ok()))
                    .child(words("Same as the Studio".into()))
            } else {
                let had = match studio.look.mode {
                    1 => format!("Studio had Blur {:.0}%", studio.look.blur),
                    2 => "Studio had Remove".to_string(),
                    3 | 4 => "Studio had Replace".to_string(),
                    _ => "Studio had none".to_string(),
                };
                let look = studio.look.clone();
                row.child(words(had)).child(
                    Button::new("ed-cambg-studio").label("Use Studio's").xsmall().outline().on_click(cx.listener(
                        move |this, _, _, cx| {
                            let look = look.clone();
                            this.change_camera_bg(cid, move |l| *l = look, cx)
                        },
                    )),
                )
            });
        }
        body.child(head).child(rows)
    }
}
