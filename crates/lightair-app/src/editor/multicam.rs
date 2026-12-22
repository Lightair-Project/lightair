//! Multicam (docs/plans/editor-parity.md, D8): clips of several cameras (and microphones) of one
//! moment made into one multicam clip, lined up by their sound; the Angles panel shows every
//! angle at the playhead, and a click on one (or its number key, while playing too) cuts to it
//! there. The sound comes from one angle, a separate microphone when there is one.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::multicam::{self, Multicam};
use lightair_render::sequence::{Clip, MediaKind, SeqRef, TrackKind};

use super::{Done, EditSession};
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// A multicam cut's name: its multicam's and the angle it shows ("Multicam 1 · Wide").
pub(super) fn multicam_name(s: &SeqRef, c: &Clip) -> Option<String> {
    let r = c.angle?;
    let mc = s.multicams.iter().find(|m| m.id == r.multicam)?;
    Some(format!("{} · {}", mc.name, mc.angles.get(r.angle).map_or("?", |a| a.name.as_str())))
}

impl EditSession {
    pub(super) fn angle_name(&self, c: &Clip) -> Option<String> {
        multicam_name(&self.view()?, c)
    }

    /// The multicam cut under the playhead (the topmost), or the one picked.
    fn multicam_here(&self) -> Option<Clip> {
        let seq = self.seq()?;
        let t = self.playhead;
        let under = seq
            .tracks
            .iter()
            .filter(|tr| tr.kind == TrackKind::Video)
            .flat_map(|tr| tr.clips.iter())
            .find(|c| c.angle.is_some() && c.start_ms <= t && t < c.end_ms());
        under.or_else(|| self.selected.and_then(|id| seq.clip(id)).filter(|c| c.angle.is_some())).cloned()
    }

    /// Make Multicam Clip: its sheet (editor/multicam_sheet) over the picked clips' media (two
    /// or more of one moment); they're replaced by the multicam when it's made.
    pub(super) fn make_multicam(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.open_multicam_sheet(cx) {
            self.note = Some(e.into());
            cx.notify();
        }
    }

    /// The picked clips and their media, the cameras first; why not, when they can't be one.
    pub(super) fn multicam_inputs(&self) -> Result<(Vec<Id>, Vec<Id>), String> {
        let Some(seq) = self.seq() else { return Err("no project is open".into()) };
        let mut picked: Vec<Clip> = self
            .picked
            .iter()
            .filter_map(|id| seq.clip(*id).cloned())
            .filter(|c| c.content.is_none() && !c.adjustment && c.compound.is_none() && c.angle.is_none())
            .collect();
        // (in the order they are on the timeline: by where they start, then the track, the lowest first)
        picked.sort_by_key(|c| (c.start_ms, std::cmp::Reverse(seq.find(c.id).map_or(0, |(t, _)| t))));
        // each medium once, the cameras first (the first is shown first)
        let mut media: Vec<(Id, bool)> = Vec::new();
        for c in &picked {
            if let Some(m) = self.medium(c.media)
                && !media.iter().any(|(id, _)| *id == m.id)
            {
                media.push((m.id, m.kind == MediaKind::Video));
            }
        }
        media.sort_by_key(|(_, video)| !*video);
        if media.len() < 2 || !media.iter().any(|(_, video)| *video) {
            return Err("Pick clips of two or more cameras (or a camera and a microphone) of the same moment.".into());
        }
        Ok((picked.iter().map(|c| c.id).collect(), media.into_iter().map(|(id, _)| id).collect()))
    }

    /// As Make Multicam Clip without the sheet (the API's): lined up by sound on a thread, or
    /// (`timecode`) by every angle's start timecode at once; why not, when it can't begin.
    pub(super) fn try_make_multicam(&mut self, timecode: bool, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(project) = self.project.clone() else { return Err("no project is open".into()) };
        let (ids, media) = self.multicam_inputs()?;
        let name = format!("Multicam {}", project.multicams.len() + 1);
        if timecode {
            let offsets = self.multicam_by_timecode(&media)?;
            let angles = media
                .iter()
                .zip(offsets)
                .filter_map(|(id, o)| self.medium(*id).map(|m| multicam::Angle { media: m.id, name: m.name.clone(), offset_ms: o }))
                .collect();
            self.take_multicam(Ok(Multicam { id: Id::new(), name, angles, sound: Some(0) }), ids, cx);
            return Ok(());
        }
        self.note = Some("Lining the angles up by their sound…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut p = project;
            let made = match p.make_multicam(&name, &media) {
                Ok(Some(id)) => {
                    p.multicams.iter().find(|m| m.id == id).cloned().ok_or_else(|| "it wasn't made".to_string())
                }
                Ok(None) => Err("those clips have no media".to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Done::Multicam(made, ids));
        });
        cx.notify();
        Ok(())
    }

    /// The project's multicams, for the Remote API.
    pub(super) fn multicams_json(&self) -> serde_json::Value {
        let Some(p) = &self.project else { return serde_json::json!({"multicams": []}) };
        serde_json::json!({"multicams": p.multicams.iter().map(|m| serde_json::json!({
            "id": m.id,
            "name": m.name,
            "sound": m.sound,
            "angles": m.angles.iter().enumerate().map(|(i, a)| serde_json::json!({"angle": i + 1, "name": a.name, "media": a.media, "offset_ms": a.offset_ms})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>()})
    }

    /// An angle named by its number (from 1, as its key) or its name, of the multicam under the
    /// playhead: its place.
    pub(super) fn angle_named(&self, key: &serde_json::Value) -> Result<usize, String> {
        let c = self.multicam_here().ok_or("no multicam clip is under the playhead")?;
        let r = c.angle.ok_or("no multicam clip is under the playhead")?;
        let view = self.view().ok_or("no project is open")?;
        let mc = view.multicams.iter().find(|m| m.id == r.multicam).ok_or("its multicam is missing")?;
        let i = match key {
            serde_json::Value::Number(n) => n.as_u64().and_then(|n| (n as usize).checked_sub(1)),
            serde_json::Value::String(s) => mc.angles.iter().position(|a| a.name.eq_ignore_ascii_case(s)),
            _ => None,
        };
        i.filter(|i| *i < mc.angles.len()).ok_or_else(|| format!("no angle {key} (1 to {})", mc.angles.len()))
    }

    /// The multicam under the playhead's sound from angle `angle`.
    pub(super) fn sound_from(&mut self, angle: usize, cx: &mut Context<Self>) -> Result<(), String> {
        let r = self.multicam_here().and_then(|c| c.angle).ok_or("no multicam clip is under the playhead")?;
        self.set_sound_angle(r.multicam, angle, cx);
        Ok(())
    }

    /// The multicam made: into the project, and onto the timeline where the picked clips were
    /// (they, and the clips linked with them, go). One undo step.
    pub(super) fn take_multicam(&mut self, made: Result<Multicam, String>, ids: Vec<Id>, cx: &mut Context<Self>) {
        let mut mc = match made {
            Ok(mc) => mc,
            Err(e) => {
                self.note = Some(format!("The multicam couldn't be made: {e}").into());
                cx.notify();
                return;
            }
        };
        // a microphone of its own sounds better than a camera's
        if let Some(i) = mc.angles.iter().position(|a| self.medium(a.media).is_some_and(|m| m.kind == MediaKind::Audio))
        {
            mc.sound = Some(i);
        }
        let first_picture = mc
            .angles
            .iter()
            .position(|a| self.medium(a.media).is_some_and(|m| m.kind == MediaKind::Video))
            .unwrap_or(0);
        let Some(seq) = self.seq() else { return };
        let here: Vec<&Clip> = ids.iter().filter_map(|id| seq.clip(*id)).collect();
        let start = here.iter().map(|c| c.start_ms).min().unwrap_or(self.playhead);
        let track =
            ids.iter().filter_map(|id| seq.find(*id)).map(|(t, _)| t).find(|t| seq.tracks[*t].kind == TrackKind::Video);
        let (canvas, angles, id) = (self.canvas, mc.angles.len(), mc.id);
        let mut placed = None;
        self.change_project(
            |p| {
                p.multicams.push(mc);
                if let Some(mut s) = p.seq_mut(canvas) {
                    let mut gone: Vec<Id> = Vec::new();
                    for c in &ids {
                        gone.push(*c);
                        gone.extend(s.linked(*c));
                    }
                    for c in gone {
                        s.remove(c);
                    }
                    placed = s.place_multicam(id, first_picture, start, track);
                    s.tidy();
                }
            },
            cx,
        );
        self.pick_only(placed);
        self.note = Some(format!(
            "Multicam made: {angles} angles lined up. Cut between them in the Angles panel, or with 1–{} as it plays.",
            angles.min(9)
        )
        .into());
        cx.notify();
    }

    /// Cuts to angle `angle` at the playhead: the multicam cut under it is split there and the
    /// part after shows that angle (all of it, at its start).
    pub(super) fn cut_to_angle(&mut self, angle: usize, cx: &mut Context<Self>) {
        // 1–5 are stars when clips are picked in the Media panel and no multicam is under the playhead
        if angle < 5 && self.multicam_here().is_none() && self.rate_keys(Some(angle as u8 + 1), cx) {
            return;
        }
        let Some(c) = self.multicam_here() else {
            self.note = Some("Put the playhead over a multicam clip to cut to an angle.".into());
            cx.notify();
            return;
        };
        let count = self
            .view()
            .and_then(|v| {
                v.multicams.iter().find(|m| Some(m.id) == c.angle.map(|a| a.multicam)).map(|m| m.angles.len())
            })
            .unwrap_or(0);
        if angle >= count || c.angle.is_some_and(|a| a.angle == angle) {
            return;
        }
        // within a frame of its start: the whole cut
        let frame = self.seq().map_or(33, |s| (1000.0 / s.fps.max(1.0)) as u64);
        let t = if self.playhead < c.start_ms + frame { c.start_ms } else { self.playhead };
        self.change(
            |s| {
                s.switch_angle(c.id, t, angle);
            },
            cx,
        );
    }

    /// A multicam cut's Video tab: which angle it shows (all of the cut).
    pub(super) fn angle_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        use gpui_kit::component::Sizable;
        use gpui_kit::component::button::{Button, ButtonVariants};
        let Some(r) = c.angle else { return body };
        let Some(mc) = self.view().and_then(|v| v.multicams.iter().find(|m| m.id == r.multicam).cloned()) else {
            return body;
        };
        let cid = c.id;
        let mut row = div().flex().flex_wrap().gap_1();
        for (i, a) in mc.angles.iter().enumerate() {
            let b = Button::new(("ed-cut-angle", i))
                .label(format!("{} {}", i + 1, a.name))
                .xsmall()
                .min_w_0()
                .flex_shrink_1();
            let b = if r.angle == i { b.primary() } else { b.outline() };
            row = row.child(b.on_click(cx.listener(move |this, _, _, cx| {
                this.change(
                    |s| {
                        s.set_angle(cid, i);
                    },
                    cx,
                )
            })));
        }
        body.child(super::looks::label("ANGLE")).child(row)
    }

    /// The angle the multicam's sound comes from.
    fn set_sound_angle(&mut self, multicam: Id, angle: usize, cx: &mut Context<Self>) {
        self.change_project(
            |p| {
                if let Some(m) = p.multicams.iter_mut().find(|m| m.id == multicam) {
                    m.sound = Some(angle);
                }
            },
            cx,
        );
    }

    /// The Angles panel: every angle of the multicam under the playhead, as it is there; the one
    /// shown outlined, the one sounding marked. A click cuts to an angle; its speaker makes it
    /// the sound.
    pub(super) fn angles_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(c), Some(view)) = (self.multicam_here(), self.view()) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .p_4()
                .child(div().text_size(px(13.)).text_color(tok::text_secondary()).child("No multicam here"))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(tok::text_tertiary())
                        .text_center()
                        .child("Clip › Make Multicam Clip, with clips of several cameras picked."),
                )
                .into_any_element();
        };
        let Some(r) = c.angle else { return div().into_any_element() };
        let Some(mc) = view.multicams.iter().find(|m| m.id == r.multicam) else {
            return div().into_any_element();
        };
        let t = self.playhead.clamp(c.start_ms, c.end_ms().saturating_sub(1));
        let mut grid = div().flex().flex_wrap().gap_2().p_3();
        for (i, a) in mc.angles.iter().enumerate() {
            let m = view.media(a.media);
            let video = m.as_ref().is_some_and(|m| m.kind == MediaKind::Video);
            // the angle at the playhead: the multicam's time on its medium
            let mut probe = c.clone();
            probe.angle = Some(multicam::AngleRef { multicam: mc.id, angle: i });
            let source = multicam::picture_source(view, &probe, t);
            let image = m.as_ref().zip(source).and_then(|(m, s)| {
                let strip = self.strips.get(&(m.path.clone(), lightair_render::face_blur::on(&c.effects).is_some()))?.clone()?;
                let n = ((s / strip.every_ms) as usize).min(strip.images.len().saturating_sub(1));
                // (nothing a privacy cut's cover hides)
                let covers = lightair_render::covers::hidden(view, &c);
                let sample = n as u64 * strip.every_ms;
                if covers.iter().any(|(a, b)| (*a..*b).contains(&c.source_held(t)))
                    || (lightair_render::covers::is_covered(m, sample) && !lightair_render::covers::is_covered(m, s))
                {
                    return None;
                }
                strip.images.get(n).cloned()
            });
            let aspect = m.as_ref().map_or(16.0 / 9.0, |m| m.width.max(1) as f32 / m.height.max(1) as f32);
            let shown = r.angle == i;
            let sounding = mc.sound.unwrap_or(r.angle) == i;
            let (mid, w) = (mc.id, 168.0);
            let picture = div()
                .relative()
                .w(px(w))
                .h(px(w / aspect.clamp(0.5, 2.4)))
                .rounded(px(6.))
                .overflow_hidden()
                .bg(rgb(0x000000))
                .border_2()
                .border_color(if shown { tok::accent_primary() } else { tok::bg_panel() })
                .map(|d| match (&image, video, source.is_some()) {
                    (Some(img_), _, _) => {
                        d.child(img(ImageSource::Render(img_.clone())).size_full().object_fit(ObjectFit::Cover))
                    }
                    (None, false, _) => d.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(ui::icon("audio-lines").size(px(22.)).text_color(tok::text_tertiary())),
                    ),
                    (None, true, false) => d.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child("Not rolling here"),
                    ),
                    (None, true, true) => d,
                })
                .child(
                    div()
                        .absolute()
                        .top(px(5.))
                        .left(px(5.))
                        .px_1p5()
                        .rounded(px(4.))
                        .bg(rgba(0x000000B0))
                        .font_family(crate::ui::MONO)
                        .text_size(px(11.))
                        .text_color(rgb(0xFFFFFF))
                        .child(format!("{}", i + 1)),
                );
            grid = grid.child(
                div()
                    .id(("ed-angle", i))
                    .flex()
                    .flex_col()
                    .w(px(w))
                    .gap_1()
                    .cursor_pointer()
                    .child(picture)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(if shown { tok::text() } else { tok::text_secondary() })
                                    .child(a.name.clone()),
                            )
                            .child(
                                ui::icon_button(
                                    ("ed-angle-sound", i),
                                    if sounding { "volume-2" } else { "volume-x" },
                                    if sounding { tok::accent_primary() } else { tok::text_tertiary() },
                                )
                                .tooltip(ui::tip(if sounding {
                                    "The sound comes from this angle"
                                } else {
                                    "Take the sound from this angle"
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_sound_angle(mid, i, cx);
                                })),
                            ),
                    )
                    .tooltip(ui::tip(format!("Cut to {} at the playhead ({})", a.name, i + 1)))
                    .on_click(cx.listener(move |this, _, _, cx| this.cut_to_angle(i, cx))),
            );
        }
        div()
            .id("ed-angles")
            .size_full()
            .scroll_y("ed-angles")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .pt_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(mc.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(format!("{} angles", mc.angles.len())),
                    ),
            )
            .child(grid)
            .into_any_element()
    }
}
