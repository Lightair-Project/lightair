//! Make Multicam Clip's sheet (docs/plans/editor-timeline-extras.md, E2-05): the cameras of the
//! picked clips lined up by Sound or by Timecode (the clock each camera recorded, read from the
//! file's timecode track). Every angle shows its start timecode and its offset against the first
//! angle in frames, editable, before anything is made. Timecode is the default when every angle
//! has it and the rates match; an angle without timecode is lined up by its sound.

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::Disableable;
use lightair_model::Id;
use lightair_render::multicam::{Angle, Multicam};
use lightair_render::sequence::MediaKind;
use lightair_render::start_timecode::{self, StartTimecode};

use super::*;

struct Row {
    media: Id,
    name: String,
    video: bool,
    tc: Option<StartTimecode>,
    /// The offset typed for it (frames against the first angle).
    edit: Option<i64>,
}

/// The sheet open on the picked clips.
pub(super) struct Sheet {
    ids: Vec<Id>,
    rows: Vec<Row>,
    by_timecode: bool,
    /// Where each starts by sound (ms against the first): read in the background.
    sound: Option<Vec<i64>>,
    /// The canvas's rate, for frames when no angle has timecode.
    fps: f64,
}

impl Sheet {
    fn rates_match(&self) -> bool {
        let mut f = self.rows.iter().filter_map(|r| r.tc).map(|t| t.fps);
        let first = f.next();
        first.is_none_or(|a| f.all(|b| (a - b).abs() < 0.01))
    }

    fn all_timecode(&self) -> bool {
        self.rows.iter().all(|r| r.tc.is_some())
    }

    fn any_timecode(&self) -> bool {
        self.rows.iter().any(|r| r.tc.is_some())
    }

    /// The rate frames are counted at.
    fn rate(&self) -> f64 {
        self.rows.iter().find_map(|r| r.tc).map_or(self.fps, |t| t.fps)
    }

    /// Each angle's place against the first (ms): by timecode (an angle without it by its sound,
    /// beside the first angle that has it) or by sound. `None` while the sound is still being read
    /// and it's needed.
    fn computed(&self) -> Option<Vec<i64>> {
        let sound = self.sound.as_deref();
        if !self.by_timecode {
            return sound.map(<[i64]>::to_vec);
        }
        let reference = self.rows.iter().position(|r| r.tc.is_some())?;
        let tc = |i: usize| self.rows[i].tc.map(|t| t.ms() as i64);
        let pos: Option<Vec<i64>> = (0..self.rows.len())
            .map(|i| match tc(i) {
                Some(t) => Some(t),
                None => sound.map(|s| s[i] - s[reference] + tc(reference).unwrap_or(0)),
            })
            .collect();
        let pos = pos?;
        Some(pos.iter().map(|p| p - pos[0]).collect())
    }

    /// What's shown and made: the computed offsets with the typed ones over them (ms against the
    /// first).
    fn relative(&self) -> Option<Vec<i64>> {
        let rate = self.rate();
        let c = self.computed()?;
        Some(c.iter().zip(&self.rows).map(|(v, r)| r.edit.map_or(*v, |f| (f as f64 * 1000.0 / rate).round() as i64)).collect())
    }
}

fn frames_label(f: i64) -> String {
    if f < 0 { format!("−{} f", -f) } else { format!("{f} f") }
}

/// A medium's start timecode: the one its facts keep (read for the Media panel), else read now.
fn start_tc(m: &lightair_render::sequence::Media) -> Option<StartTimecode> {
    m.facts().and_then(|f| f.timecode).or_else(|| start_timecode::read(&m.path))
}

fn fps_label(f: f64) -> String {
    if (f - f.round()).abs() < 0.001 { format!("{}", f.round() as i64) } else { format!("{f:.2}") }
}

impl EditSession {
    /// The multicam made, its angles from `by_timecode` start timecodes (API: every angle needs one).
    pub(super) fn multicam_by_timecode(&self, media: &[Id]) -> Result<Vec<u64>, String> {
        let tcs: Vec<(String, Option<StartTimecode>)> =
            media.iter().filter_map(|id| self.medium(*id)).map(|m| (m.name.clone(), start_tc(m))).collect();
        if let Some((name, _)) = tcs.iter().find(|(_, t)| t.is_none()) {
            return Err(format!("{name} has no timecode"));
        }
        let t: Vec<StartTimecode> = tcs.iter().filter_map(|(_, t)| *t).collect();
        if t.iter().any(|x| (x.fps - t[0].fps).abs() > 0.01) {
            return Err("the timecodes are at different rates".into());
        }
        let ms: Vec<i64> = t.iter().map(|x| x.ms() as i64).collect();
        let first = *ms.iter().min().unwrap_or(&0);
        Ok(ms.iter().map(|m| (m - first) as u64).collect())
    }

    /// Make Multicam Clip: its sheet over the picked clips.
    pub(super) fn open_multicam_sheet(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (ids, media) = self.multicam_inputs()?;
        let mut rows = Vec::new();
        let mut picked = Vec::new();
        for id in &media {
            let Some(m) = self.medium(*id) else { continue };
            rows.push(Row { media: *id, name: m.name.clone(), video: m.kind == MediaKind::Video, tc: start_tc(m), edit: None });
            picked.push(m.clone());
        }
        let fps = self.seq().map_or(30.0, |s| s.fps);
        let mut sheet = Sheet { ids, rows, by_timecode: false, sound: None, fps };
        sheet.by_timecode = sheet.all_timecode() && sheet.rates_match();
        // the sound lined up in the background (an angle without timecode falls back to it)
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = Project::sound_starts(&picked).map_err(|e| e.to_string());
            let _ = tx.send(Done::MulticamSound(r));
        });
        self.multicam_sheet = Some(sheet);
        cx.notify();
        Ok(())
    }

    pub(super) fn take_multicam_sound(&mut self, r: Result<Vec<i64>, String>, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.multicam_sheet {
            // (a failed reading: every angle at the start, still editable)
            s.sound = Some(r.unwrap_or_else(|_| vec![0; s.rows.len()]));
            cx.notify();
        }
    }

    fn make_from_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.multicam_sheet else { return };
        let Some(rel) = s.relative() else { return };
        let earliest = rel.iter().copied().min().unwrap_or(0);
        let angles: Vec<Angle> = s.rows.iter().zip(&rel).map(|(r, v)| Angle { media: r.media, name: r.name.clone(), offset_ms: (v - earliest) as u64 }).collect();
        let ids = s.ids.clone();
        let name = format!("Multicam {}", self.project.as_ref().map_or(0, |p| p.multicams.len()) + 1);
        self.multicam_sheet = None;
        self.take_multicam(Ok(Multicam { id: Id::new(), name, angles, sound: Some(0) }), ids, cx);
    }

    /// The sheet (over every panel), when open.
    pub(super) fn multicam_sheet_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.multicam_sheet.as_ref()?;
        let rate = s.rate();
        let rel = s.relative();
        let mixed = (!s.rates_match()).then(|| {
            let first = s.rows.iter().find_map(|r| r.tc).map_or(0.0, |t| t.fps);
            s.rows.iter().find_map(|r| r.tc.filter(|t| (t.fps - first).abs() > 0.01).map(|t| (r.name.clone(), t.fps))).unwrap_or_default()
        });
        let can_tc = s.any_timecode() && mixed.is_none();
        let lacking: Vec<String> = s.rows.iter().filter(|r| r.tc.is_none()).map(|r| r.name.clone()).collect();
        let mode = s.by_timecode;
        let seg = self.segmented(
            SharedString::from("ed-mc-sync"),
            &[("Sound", false), ("Timecode", true)],
            mode,
            |this, v, cx| {
                if let Some(s) = &mut this.multicam_sheet
                    && (!v || (s.any_timecode() && s.rates_match()))
                {
                    s.by_timecode = v;
                    // (typed offsets belong to the choice they were made under)
                    s.rows.iter_mut().for_each(|r| r.edit = None);
                }
                cx.notify();
            },
            cx,
        );
        let mut rows = div().flex().flex_col().gap_1();
        for (i, r) in s.rows.iter().enumerate() {
            let frames = rel.as_ref().map(|v| (v[i] as f64 * rate / 1000.0).round() as i64);
            let field = frames.map(|f| crate::number_field::Field {
                key: SharedString::from(format!("ed-mc-off-{i}")),
                label: div().into_any_element(),
                value: f as f32,
                text: frames_label(f),
                step: 1.0,
                snap: 1.0,
                reset: Some(0.0),
                apply: Rc::new(move |this: &mut Self, v, cx| {
                    if let Some(s) = &mut this.multicam_sheet {
                        s.rows[i].edit = Some(v.round() as i64);
                    }
                    cx.notify();
                }),
            });
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(px(44.))
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .child(div().size(px(28.)).flex_none().flex().items_center().justify_center().rounded(px(5.)).bg(tok::bg_raised()).child(ui::icon(if r.video { "video" } else { "mic" }).size(px(14.)).text_color(tok::text_secondary())))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().min_w_0().truncate().text_size(px(13.)).child(r.name.clone()))
                            .child(match r.tc {
                                Some(t) => div().font_family(ui::MONO).text_size(px(11.)).text_color(tok::text_secondary()).child(t.label()),
                                None => div().text_size(px(11.)).text_color(tok::text_tertiary()).child("No timecode"),
                            }),
                    )
                    .child(match field {
                        Some(f) => div().w(px(84.)).child(crate::number_field::field(&self.number_fields, f, cx)),
                        None => div().w(px(84.)).text_size(px(11.)).text_color(tok::text_tertiary()).child("Listening…"),
                    }),
            );
        }
        let rate_row = match &mixed {
            Some((name, fps)) => div().text_size(px(12.)).text_color(rgb(0xFBBF24)).child(format!("Mixed rates: {name} is {}. They line up by sound.", fps_label(*fps))),
            None if s.any_timecode() => div().text_size(px(12.)).text_color(tok::text_secondary()).child(format!("{} fps · all match", fps_label(rate))),
            None => div().text_size(px(12.)).text_color(tok::text_tertiary()).child("No timecode in these files. They line up by sound."),
        };
        let warning = (mode && !lacking.is_empty()).then(|| {
            let who = lacking.join(", ");
            div().text_size(px(12.)).text_color(rgb(0xFBBF24)).child(format!("{who} {} no timecode, so {} lined up by its sound.", if lacking.len() == 1 { "has" } else { "have" }, if lacking.len() == 1 { "it's" } else { "they're" }))
        });
        let ready = rel.is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .px_5()
            .py_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Line up by"))
                    .child(ui::info("ed-mc-sync-info", "Timecode lines cameras up by the clock they recorded; sound by what they heard. Use timecode when the cameras were jammed together."))
                    .child(div().flex_1())
                    .child(div().w(px(180.)).child(seg)),
            )
            .child(rows)
            .children(warning)
            .child(rate_row);
        let _ = can_tc;
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .bg(tok::bg_app().opacity(0.35))
            .child(div().flex_1())
            .child(Button::new("ed-mc-cancel").label("Cancel").small().ghost().on_click(cx.listener(|this, _, _, cx| {
                this.multicam_sheet = None;
                cx.notify();
            })))
            .child(Button::new("ed-mc-make").label("Make multicam").small().primary().disabled(!ready).on_click(cx.listener(|this, _, _, cx| this.make_from_sheet(cx))));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.6))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.multicam_sheet = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("multicam-sheet")
                        .flex()
                        .flex_col()
                        .w(px(500.))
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
                                this.multicam_sheet = None;
                                cx.notify();
                                cx.stop_propagation();
                            }
                        }))
                        .child(div().flex().items_center().h(px(48.)).px_5().child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Make multicam clip")))
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}

use lightair_render::sequence::Project;

impl EditSession {
    /// For the check driver: every clip picked and the sheet open.
    pub fn check_multicam(&mut self, what: &str, cx: &mut Context<Self>) {
        let all: Vec<Id> = self.seq().map(|s| s.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter().map(|c| c.id)).collect()).unwrap_or_default();
        self.picked = all.into_iter().collect();
        if what == "close" {
            self.multicam_sheet = None;
        } else if self.multicam_sheet.is_none() {
            self.make_multicam(cx);
        }
        if let Some(s) = &mut self.multicam_sheet
            && what == "timecode"
        {
            s.by_timecode = true;
        }
        if what == "make" {
            self.make_from_sheet(cx);
        }
        cx.notify();
    }
}
