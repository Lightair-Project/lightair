//! Auto-reframe (docs/plans/auto-reframe.md): the **Copy to another shape** sheet (Fit, Fill or
//! Follow subject), and the Compose tab's Frame section for a clip whose frame follows its
//! subject. A followed clip is studied once on a thread (its progress shown, cancellable); the
//! study is kept in the cache (`lightair_render::reframe::study_file`), so another copy of the
//! same clip needs none. The copy is made at once; its clips follow when their study is done
//! (filling the frame until then).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Disableable;
use lightair_render::reframe::{self, Reframe, Subject};
use lightair_render::sequence::{Clip, Refit, ReframeHow};

use super::looks::{label_hint, with_hint};
use super::*;

/// The shapes the sheet offers: name and size.
const SHAPES: [(&str, (u32, u32)); 4] =
    [("Landscape", (1920, 1080)), ("Vertical", (1080, 1920)), ("Square", (1080, 1080)), ("Portrait", (1080, 1350))];

/// How the sheet's copy places its pictures.
#[derive(Clone, Copy, PartialEq, Eq)]
enum How {
    Fit,
    Fill,
    Follow,
}

/// The sheet, open.
pub(super) struct CopySheet {
    /// The canvas copied.
    from: Id,
    shape: usize,
    how: How,
    subject: Subject,
    smoothness: f32,
    headroom: f32,
    /// The copy has been made; the clips still being studied.
    making: Option<Vec<Id>>,
}

/// A clip being studied.
struct Job {
    progress: f32,
    stop: Arc<AtomicBool>,
}

/// The studies going on (and waiting), and the clips that couldn't be followed (why).
#[derive(Default)]
pub(super) struct Reframing {
    pub sheet: Option<CopySheet>,
    jobs: HashMap<Id, Job>,
    queue: VecDeque<Id>,
    failed: HashMap<Id, String>,
}

/// Where a clip's following stands.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Analysing(f32),
    Queued,
    Failed(String),
    /// Studied: how many times its frame moves.
    Followed(usize),
    /// Studied, but the clip has been trimmed out past what was, or its subject changed.
    OutOfDate,
    /// Following, nothing studied yet and nothing going on (a project from elsewhere).
    Waiting,
}

const NOTHING: &str = "Nothing to follow in this part of the clip.";
/// Studies at once.
const AT_ONCE: usize = 2;

impl EditSession {
    /// Whether `c` is a clip whose frame can follow a subject.
    pub(super) fn followable(&self, c: &Clip) -> bool {
        reframe::followable(c, self.medium(c.media))
    }

    fn reframe_state(&self, c: &Clip) -> Option<State> {
        let r = c.reframe.as_ref()?;
        if let Some(j) = self.reframing.jobs.get(&c.id) {
            return Some(State::Analysing(j.progress));
        }
        if self.reframing.queue.contains(&c.id) {
            return Some(State::Queued);
        }
        if let Some(why) = self.reframing.failed.get(&c.id) {
            return Some(State::Failed(why.clone()));
        }
        if r.analysed.is_none() {
            return Some(State::Waiting);
        }
        if !r.covers(c) {
            return Some(State::OutOfDate);
        }
        let moves = self.medium(c.media).and_then(|m| reframe::moves_of(c, m));
        Some(moves.map_or(State::Waiting, State::Followed))
    }

    // ------------------------------------------------------------ the sheet

    /// Copy to another shape: the sheet open on the canvas shown, `size` chosen.
    pub(super) fn open_copy_sheet(&mut self, size: (u32, u32), cx: &mut Context<Self>) {
        let shape = SHAPES.iter().position(|s| s.1 == size).unwrap_or(1);
        let d = Reframe::default();
        self.reframing.sheet = Some(CopySheet {
            from: self.canvas,
            shape,
            how: How::Follow,
            subject: d.subject,
            smoothness: d.smoothness,
            headroom: d.headroom,
            making: None,
        });
        cx.notify();
    }

    fn close_copy_sheet(&mut self, cx: &mut Context<Self>) {
        // (cancelled while studying: the clips fill the frame)
        if let Some(ids) = self.reframing.sheet.as_ref().and_then(|s| s.making.clone()) {
            for id in ids {
                self.stop_reframe(id);
            }
        }
        self.reframing.sheet = None;
        cx.notify();
    }

    /// The copy made as the sheet says, shown. Following clips are studied; the sheet stays
    /// with its progress until they are.
    fn copy_from_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.reframing.sheet.as_ref().filter(|s| s.making.is_none()) else { return };
        let (from, size, how) = (s.from, SHAPES[s.shape.min(3)].1, s.how);
        let r = Reframe { subject: s.subject, smoothness: s.smoothness, headroom: s.headroom, analysed: None };
        let mut made = None;
        match how {
            How::Follow => {
                self.change_project(|p| made = p.copy_canvas_following(from, size, r, None), cx);
            }
            How::Fit | How::Fill => {
                let refit = if how == How::Fit { Refit::Fit } else { Refit::Fill };
                self.change_project(|p| made = p.copy_canvas(from, size, refit, None).map(|id| (id, Vec::new())), cx);
            }
        }
        let Some((id, followed)) = made else {
            self.reframing.sheet = None;
            cx.notify();
            return;
        };
        self.show_canvas(id, cx);
        if followed.is_empty() {
            self.reframing.sheet = None;
        } else {
            if let Some(s) = &mut self.reframing.sheet {
                s.making = Some(followed.clone());
            }
            for c in followed {
                self.analyse_reframe(c, cx);
            }
        }
        cx.notify();
    }

    /// The sheet's progress line: how many of its clips are studied, and how far.
    fn making_progress(&self) -> Option<(usize, usize, f32)> {
        let ids = self.reframing.sheet.as_ref()?.making.as_ref()?;
        let total = ids.len();
        let waiting =
            ids.iter().filter(|i| self.reframing.jobs.contains_key(i) || self.reframing.queue.contains(i)).count();
        let partial: f32 = ids.iter().filter_map(|i| self.reframing.jobs.get(i)).map(|j| j.progress).sum();
        let done = total - waiting;
        Some((done, total, ((done as f32 + partial) / total.max(1) as f32).clamp(0.0, 1.0)))
    }

    // ------------------------------------------------------------ studying

    /// A clip, wherever its canvas is.
    fn clip_anywhere(&self, id: Id) -> Option<Clip> {
        let p = self.project.as_ref()?;
        p.canvases.iter().chain(&p.compounds).find_map(|c| c.sequence.clip(id)).cloned()
    }

    /// Settings of a clip's reframe changed (in whichever canvas it is: one undo step).
    fn change_reframe(&mut self, clip: Id, f: impl FnOnce(&mut Reframe), cx: &mut Context<Self>) {
        self.change_project(
            |p| {
                let c = p.canvases.iter_mut().chain(p.compounds.iter_mut()).find_map(|c| c.sequence.clip_mut(clip));
                if let Some(r) = c.and_then(|c| c.reframe.as_mut()) {
                    f(r);
                }
            },
            cx,
        );
    }

    /// The clip's stretch studied (queued, a couple at once), or the study found in the cache.
    pub(super) fn analyse_reframe(&mut self, clip: Id, cx: &mut Context<Self>) {
        let Some(c) = self.clip_anywhere(clip) else { return };
        let (Some(m), Some(r)) = (self.medium(c.media).cloned(), c.reframe) else { return };
        if self.reframing.jobs.contains_key(&clip) || self.reframing.queue.contains(&clip) {
            return;
        }
        self.reframing.failed.remove(&clip);
        let range = (c.in_ms, c.out_ms);
        if reframe::study_file(&m, range, &r.subject).is_file() {
            self.take_reframed(clip, Ok(range), cx);
            return;
        }
        self.reframing.queue.push_back(clip);
        self.start_reframe_jobs(cx);
        cx.notify();
    }

    fn start_reframe_jobs(&mut self, _cx: &mut Context<Self>) {
        while self.reframing.jobs.len() < AT_ONCE {
            let Some(clip) = self.reframing.queue.pop_front() else { break };
            let Some(c) = self.clip_anywhere(clip) else { continue };
            let (Some(m), Some(r)) = (self.medium(c.media).cloned(), c.reframe) else { continue };
            let range = (c.in_ms, c.out_ms);
            let stop = Arc::new(AtomicBool::new(false));
            self.reframing.jobs.insert(clip, Job { progress: 0.0, stop: stop.clone() });
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let mut shown = 0u32;
                let found = reframe::study(&m, range, r.subject, |f| {
                    let pct = (f * 100.0) as u32;
                    if pct > shown {
                        shown = pct;
                        let _ = tx.send(Done::Reframing(clip, f));
                    }
                    !stop.load(Ordering::Relaxed)
                });
                let r = match found {
                    _ if stop.load(Ordering::Relaxed) => Err(String::new()),
                    Ok(study) if study.usable() => {
                        let file = reframe::study_file(&m, range, &r.subject);
                        match study.save(&file) {
                            Ok(()) => {
                                reframe::forget(&file);
                                Ok(range)
                            }
                            Err(e) => Err(format!("The study couldn't be kept: {e}")),
                        }
                    }
                    Ok(_) => Err(NOTHING.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                let _ = tx.send(Done::Reframed(clip, r));
            });
        }
    }

    fn stop_reframe(&mut self, clip: Id) {
        self.reframing.queue.retain(|c| *c != clip);
        if let Some(j) = self.reframing.jobs.remove(&clip) {
            j.stop.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn take_reframing(&mut self, clip: Id, f: f32, cx: &mut Context<Self>) {
        if let Some(j) = self.reframing.jobs.get_mut(&clip) {
            j.progress = f;
            cx.notify();
        }
    }

    /// A study finished: the clip follows it (one undo step), or why it couldn't (an empty
    /// reason: it was stopped).
    pub(super) fn take_reframed(&mut self, clip: Id, r: Result<(u64, u64), String>, cx: &mut Context<Self>) {
        self.reframing.jobs.remove(&clip);
        match r {
            Ok(range) => self.change_reframe(clip, |r| r.analysed = Some(range), cx),
            Err(why) if why.is_empty() => {}
            Err(why) => {
                self.reframing.failed.insert(clip, why);
            }
        }
        self.start_reframe_jobs(cx);
        // the sheet closes when its clips are all studied
        if self.reframing.sheet.as_ref().is_some_and(|s| s.making.is_some())
            && self.making_progress().is_some_and(|p| p.0 == p.1)
        {
            self.reframing.sheet = None;
        }
        cx.notify();
    }

    // ------------------------------------------------------------ the inspector

    /// The Frame section of a clip's Compose tab: Fit, Fill or Follow, and what following
    /// follows.
    pub(super) fn reframe_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        if !self.followable(c) {
            return body;
        }
        let cid = c.id;
        let take = self.medium(c.media).is_some_and(|m| m.studio_take.is_some());
        let following = c.reframe.is_some();
        let fill = self
            .medium(c.media)
            .filter(|m| m.studio_take.is_none() && m.height > 0)
            .zip(self.seq().map(|s| s.size))
            .map(|(m, size)| reframe::cover(m.width as f32 / m.height as f32, (size.0 as f32, size.1 as f32)));
        let current = match (&c.reframe, fill) {
            (Some(_), _) => 2u8,
            (None, Some(k)) if k > 1.001 && c.transform.scale >= k * 0.99 => 1,
            (None, _) => 0,
        };
        let options: Vec<(&'static str, u8)> =
            if take { vec![("Fit", 0), ("Follow", 2)] } else { vec![("Fit", 0), ("Fill", 1), ("Follow", 2)] };
        let how = self.segmented(
            "ed-reframe-how".into(),
            &options,
            current,
            move |this, v, cx| this.set_reframe_how(cid, v, cx),
            cx,
        );
        let title = label_hint(
            "FRAME",
            "How the picture sits in the frame. Fit keeps it whole, Fill covers the frame, Follow covers it and moves the picture so the subject stays in view.",
        );
        let settings = self.reframe_settings(c, cx);
        body.child(title).child(how).child(ui::motion::reveal("ed-reframe-body", 8.0, following, move || settings))
    }

    fn set_reframe_how(&mut self, clip: Id, how: u8, cx: &mut Context<Self>) {
        let Some(c) = self.clip_anywhere(clip) else { return };
        let had = c.reframe;
        let how = match how {
            0 => ReframeHow::Fit,
            1 => ReframeHow::Fill,
            _ => ReframeHow::Follow(had.unwrap_or_default()),
        };
        let media = self.project.as_ref().map(|p| p.media.clone()).unwrap_or_default();
        self.change(|s| s.reframe_clip(&media, clip, how), cx);
        if matches!(how, ReframeHow::Follow(_)) && had.is_none() {
            self.analyse_reframe(clip, cx);
        } else if !matches!(how, ReframeHow::Follow(_)) {
            self.stop_reframe(clip);
            self.reframing.failed.remove(&clip);
        }
    }

    fn reframe_settings(&self, c: &Clip, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let r = c.reframe.unwrap_or_default();
        let state = self.reframe_state(c);
        let dot = |colour: Hsla| div().flex_none().size(px(6.)).rounded_full().bg(colour);
        let words = |t: String| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(ui::MONO)
                .text_size(px(11.))
                .text_color(tok::text_secondary())
                .child(t)
        };
        let bar = div().flex().items_center().gap_2().min_h(px(32.)).px_2().py_1().rounded(px(6.)).bg(tok::bg_app());
        let again = |cx: &mut Context<Self>| {
            Button::new("ed-reframe-again").label("Analyse again").xsmall().outline().on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(c) = this.clip_anywhere(cid)
                        && let (Some(m), Some(r)) = (this.medium(c.media), c.reframe)
                    {
                        let _ = std::fs::remove_file(reframe::study_file(m, (c.in_ms, c.out_ms), &r.subject));
                    }
                    this.change_reframe(cid, |r| r.analysed = None, cx);
                    this.analyse_reframe(cid, cx);
                },
            ))
        };
        let status =
            match &state {
                Some(State::Analysing(f)) => {
                    bar.child(dot(tok::accent_primary()))
                        .child(div().flex_none().text_size(px(12.)).text_color(tok::text()).child("Analysing"))
                        .child(div().flex_1().h(px(4.)).rounded_full().bg(tok::border()).child(
                            div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(f.clamp(0.0, 1.0))),
                        ))
                        .child(
                            div()
                                .flex_none()
                                .w(px(30.))
                                .flex()
                                .justify_end()
                                .font_family(ui::MONO)
                                .text_size(px(11.))
                                .text_color(tok::text_secondary())
                                .child(format!("{:.0}%", f * 100.0)),
                        )
                        .child(
                            ui::icon_button("ed-reframe-cancel", "x", tok::text_secondary())
                                .tooltip(ui::tip("Stop"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.stop_reframe(cid);
                                    this.reframing.failed.insert(cid, String::new());
                                    cx.notify();
                                })),
                        )
                }
                Some(State::Queued) => bar.child(dot(tok::warn())).child(words("Waiting to be analysed".into())),
                Some(State::Failed(why)) => bar
                    .child(ui::icon("triangle-alert").size(px(13.)).text_color(tok::warn()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(tok::text_secondary())
                            .child(if why.is_empty() { "Not analysed".to_string() } else { why.clone() }),
                    )
                    .child(again(cx)),
                Some(State::Followed(n)) => bar
                    .child(dot(tok::ok()))
                    .child(words(format!("Followed · {n} move{}", if *n == 1 { "" } else { "s" })))
                    .child(again(cx)),
                Some(State::OutOfDate) => {
                    bar.child(dot(tok::warn())).child(words("Followed · out of date".into())).child(again(cx))
                }
                Some(State::Waiting) | None => {
                    bar.child(dot(tok::warn())).child(words("Not analysed".into())).child(again(cx))
                }
            };
        let follows = self.segmented(
            "ed-reframe-subject".into(),
            &[("Auto", 0u8), ("Person", 1), ("Face", 2)],
            match r.subject {
                Subject::Auto | Subject::Pick(..) => 0,
                Subject::Person => 1,
                Subject::Face => 2,
            },
            move |this, v, cx| {
                let subject = [Subject::Auto, Subject::Person, Subject::Face][v as usize % 3];
                this.change_reframe(cid, |r| r.subject = subject, cx);
                this.change_reframe(cid, |r| r.analysed = None, cx);
                this.analyse_reframe(cid, cx);
            },
            cx,
        );
        let follows = div()
            .flex()
            .items_center()
            .gap_2()
            .child(with_hint(
                div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Follows"),
                FOLLOWS_HINT,
            ))
            .child(div().flex_1().min_w_0().child(follows));
        let smoothness = self.number(
            "ed-reframe-smooth".into(),
            "Smoothness",
            r.smoothness * 100.0,
            format!("{:.0}%", r.smoothness * 100.0),
            1.0 / 6.0,
            1.0,
            Some(60.0),
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_reframe(cid, |r| r.smoothness = (v / 100.0).clamp(0.0, 1.0), cx)
            }),
            cx,
        );
        let headroom = self.number(
            "ed-reframe-head".into(),
            "Headroom",
            r.headroom * 100.0,
            format!("{:.0}%", r.headroom * 100.0),
            1.0 / 6.0,
            1.0,
            Some(35.0),
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_reframe(cid, |r| r.headroom = (v / 100.0).clamp(0.1, 0.9), cx)
            }),
            cx,
        );
        let studied = matches!(state, Some(State::Followed(_)));
        let take = self.medium(c.media).is_some_and(|m| m.studio_take.is_some());
        let bake = Button::new("ed-reframe-bake")
            .label("Edit as keyframes")
            .xsmall()
            .outline()
            .disabled(!studied || take)
            .on_click(cx.listener(move |this, _, _, cx| {
                let media = this.project.as_ref().map(|p| p.media.clone()).unwrap_or_default();
                this.change(
                    |s| {
                        s.bake_reframe(&media, cid, 100);
                    },
                    cx,
                );
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(status)
            .child(follows)
            .child(with_hint(smoothness, SMOOTH_HINT))
            .child(with_hint(headroom, HEAD_HINT))
            .child(div().flex().child(with_hint(div(), BAKE_HINT).child(bake)))
    }

    // ------------------------------------------------------------ the sheet, drawn

    /// The sheet, when it's open.
    pub(super) fn reframe_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.reframing.sheet.as_ref()?;
        let from_size = self.project.as_ref().and_then(|p| p.canvas(s.from)).map_or((1920, 1080), |c| c.sequence.size);
        let from_name =
            self.project.as_ref().and_then(|p| p.canvas(s.from)).map(|c| c.name.clone()).unwrap_or_default();
        let to = SHAPES[s.shape.min(3)].1;
        let busy = s.making.is_some();
        let shape_label = |size: (u32, u32)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(lightair_render::sequence::Canvas::shape_name(size)),
                )
                .child(
                    div()
                        .font_family(ui::MONO)
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .child(format!("{}×{}", size.0, size.1)),
                )
        };
        let mut chips = div().flex().gap_1();
        for (i, (name, _)) in SHAPES.iter().enumerate() {
            let on = s.shape == i;
            chips = chips.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("reframe-shape-{i}"))))
                    .px_3()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()).font_weight(FontWeight::MEDIUM))
                    .when(!on, |d| {
                        d.bg(tok::bg_raised()).text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
                    })
                    .child(*name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.reframing.sheet.as_mut().filter(|s| s.making.is_none()) {
                            s.shape = i;
                        }
                        cx.notify();
                    })),
            );
        }
        let route = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!("From {from_name}")))
                    .child(shape_label(from_size)),
            )
            .child(ui::icon("arrow-right").size(px(14.)).text_color(tok::text_tertiary()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child("To"))
                    .child(shape_label(to)),
            );

        let mut cards = div().grid().grid_cols(3).gap_2();
        for (i, (how, name, blurb)) in [
            (How::Fit, "Fit", "Whole picture, bars around it"),
            (How::Fill, "Fill", "Covers the frame, cut at the sides"),
            (How::Follow, "Follow subject", "Covers it and keeps the subject in view"),
        ]
        .into_iter()
        .enumerate()
        {
            let on = s.how == how;
            let id = ElementId::Name(SharedString::from(format!("reframe-how-{i}")));
            let now = std::time::Instant::now();
            let ring = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
            cards = cards.child(
                div()
                    .id(id)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .border_2()
                    .border_color(ui::motion::mix_color(tok::bg_raised(), rgb(0xFFFFFF).into(), ring.value(now)))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(drawn_result(how, from_size, to))
                    .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(tok::text()).child(name))
                    .child(
                        div()
                            .h(px(28.))
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .text_center()
                            .text_color(tok::text_tertiary())
                            .child(blurb),
                    )
                    .child(ui::motion::ticking(ring.moving(now)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.reframing.sheet.as_mut().filter(|s| s.making.is_none()) {
                            s.how = how;
                        }
                        cx.notify();
                    })),
            );
        }

        let subject_row = {
            let chips = self.segmented(
                "reframe-subject".into(),
                &[("Auto", 0u8), ("Person", 1), ("Face", 2)],
                match s.subject {
                    Subject::Auto | Subject::Pick(..) => 0,
                    Subject::Person => 1,
                    Subject::Face => 2,
                },
                |this, v, cx| {
                    if let Some(s) = this.reframing.sheet.as_mut().filter(|s| s.making.is_none()) {
                        s.subject = [Subject::Auto, Subject::Person, Subject::Face][v as usize % 3];
                    }
                    cx.notify();
                },
                cx,
            );
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(with_hint(
                    div().w(px(84.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child("Follows"),
                    FOLLOWS_HINT,
                ))
                .child(div().flex_1().min_w_0().child(chips))
        };
        let smooth = self.number(
            "reframe-smooth".into(),
            "Smoothness",
            s.smoothness * 100.0,
            format!("{:.0}%", s.smoothness * 100.0),
            1.0 / 6.0,
            1.0,
            Some(60.0),
            std::rc::Rc::new(|this: &mut Self, v: f32, cx: &mut Context<Self>| {
                if let Some(s) = this.reframing.sheet.as_mut() {
                    s.smoothness = (v / 100.0).clamp(0.0, 1.0);
                }
                cx.notify();
            }),
            cx,
        );
        let head = self.number(
            "reframe-head".into(),
            "Headroom",
            s.headroom * 100.0,
            format!("{:.0}%", s.headroom * 100.0),
            1.0 / 6.0,
            1.0,
            Some(35.0),
            std::rc::Rc::new(|this: &mut Self, v: f32, cx: &mut Context<Self>| {
                if let Some(s) = this.reframing.sheet.as_mut() {
                    s.headroom = (v / 100.0).clamp(0.1, 0.9);
                }
                cx.notify();
            }),
            cx,
        );
        let follow = s.how == How::Follow;
        let options = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(subject_row)
            .child(with_hint(smooth, SMOOTH_HINT))
            .child(with_hint(head, HEAD_HINT));
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .px_5()
            .py_3()
            .child(route)
            .child(chips)
            .child(cards)
            .child(ui::motion::reveal("reframe-options", 8.0, follow && !busy, move || options));
        if let Some((done, total, f)) = self.making_progress() {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(32.))
                    .px_2()
                    .rounded(px(6.))
                    .bg(tok::bg_app())
                    .child(div().flex_none().size(px(6.)).rounded_full().bg(tok::accent_primary()))
                    .child(div().flex_none().text_size(px(12.)).text_color(tok::text()).child(format!(
                        "Analysing {} of {} clip{}",
                        (done + 1).min(total),
                        total,
                        if total == 1 { "" } else { "s" }
                    )))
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
                            .w(px(30.))
                            .flex()
                            .justify_end()
                            .font_family(ui::MONO)
                            .text_size(px(11.))
                            .text_color(tok::text_secondary())
                            .child(format!("{:.0}%", f * 100.0)),
                    ),
            );
        }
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
            .child(
                Button::new("reframe-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_copy_sheet(cx))),
            )
            .child(
                Button::new("reframe-copy")
                    .label("Copy")
                    .small()
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_from_sheet(cx))),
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
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_copy_sheet(cx)))
                .child(
                    div()
                        .id("copy-shape-sheet")
                        .flex()
                        .flex_col()
                        .w(px(520.))
                        .max_h(relative(0.9))
                        .overflow_hidden()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            match ev.keystroke.key.as_str() {
                                "escape" => this.close_copy_sheet(cx),
                                "enter" => this.copy_from_sheet(cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(48.))
                                .px_5()
                                .child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Copy to another shape"),
                                )
                                .child(div().flex_1())
                                .child(
                                    ui::icon_button("reframe-x", "x", tok::text_tertiary())
                                        .on_click(cx.listener(|this, _, _, cx| this.close_copy_sheet(cx))),
                                ),
                        )
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    /// For the check driver: the sheet open on the canvas shown (`follow`: its three cards, the
    /// third picked), or a clip of it picked to show its Frame section.
    pub fn check_reframe(&mut self, size: (u32, u32), cx: &mut Context<Self>) {
        self.open_copy_sheet(size, cx);
    }

    /// For the check driver: the sheet's Copy pressed.
    pub fn check_reframe_copy(&mut self, cx: &mut Context<Self>) {
        self.copy_from_sheet(cx);
    }

    /// For the check driver: the clip picked (its Compose tab shown) and where its following
    /// stands, logged.
    pub fn check_reframe_state(&mut self, n: usize, cx: &mut Context<Self>) {
        let id = self.seq().and_then(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).nth(n)).map(|c| c.id);
        self.pick_only(id);
        self.tab = InspectorTab::Compose;
        let state = id.and_then(|i| self.clip_anywhere(i)).and_then(|c| self.reframe_state(&c));
        tracing::info!(?state, studying = self.reframing.jobs.len(), "CHECK reframe");
        cx.notify();
    }
}

const FOLLOWS_HINT: &str = "What the frame keeps in view. Auto picks the largest face, or the person, in each shot. A screen recording follows its pointer.";
const SMOOTH_HINT: &str =
    "Higher glides the frame between positions. Lower keeps closer to the subject, with more movement.";
const HEAD_HINT: &str =
    "Where the subject sits from the top of the new frame, when the picture has room to move up and down.";
const BAKE_HINT: &str =
    "Turns the followed path into position keyframes you can adjust by hand. The clip stops following.";

/// A card's drawing of what the copy does: the new frame (its shape), the picture in it.
fn drawn_result(how: How, from: (u32, u32), to: (u32, u32)) -> Div {
    let box_h = 56.0f32;
    let aspect = to.0 as f32 / to.1.max(1) as f32;
    let (fw, fh) = if aspect >= 1.0 {
        (box_h * aspect.min(1.6), box_h * aspect.min(1.6) / aspect)
    } else {
        (box_h * aspect, box_h)
    };
    let src = from.0 as f32 / from.1.max(1) as f32;
    let picture = tok::bg_selected();
    let frame = div()
        .relative()
        .w(px(fw))
        .h(px(fh))
        .overflow_hidden()
        .rounded(px(3.))
        .bg(tok::bg_app())
        .border_1()
        .border_color(tok::border_strong());
    let frame = match how {
        How::Fit => {
            let (pw, ph) = if src >= aspect { (fw, fw / src) } else { (fh * src, fh) };
            frame.flex().items_center().justify_center().child(div().w(px(pw)).h(px(ph)).bg(picture))
        }
        How::Fill | How::Follow => {
            let (pw, ph) = if src >= aspect { (fh * src, fh) } else { (fw, fw / src) };
            let inner =
                div().absolute().top(px((fh - ph) / 2.0)).left(px((fw - pw) / 2.0)).w(px(pw)).h(px(ph)).bg(picture);
            let frame = frame.child(inner);
            if how == How::Follow {
                frame.child(
                    div()
                        .absolute()
                        .top(px(fh * 0.3))
                        .left(px(fw / 2.0 - 4.5))
                        .size(px(9.))
                        .rounded_full()
                        .bg(tok::accent_primary()),
                )
            } else {
                frame
            }
        }
    };
    div().h(px(box_h + 2.0)).flex().items_center().justify_center().child(frame)
}
