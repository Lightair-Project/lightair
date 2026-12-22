//! The card: a finished recording at the bottom left of the display it was recorded on, with Copy,
//! Open, Find and Edit. It slides in, shows how far its video is, and slides away when it's left alone
//! for ten seconds. A button pressed before the video is ready shows its own percentage and does its
//! thing once it is. The picture can be dragged into another app then.
//!
//! Another recording hides it; what was asked of it still happens, and if that isn't over when the
//! next one ends, both are there, the newest at the bottom. "Last recording" in the icon's menu
//! brings the last one back.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_platform::overlay::Frame;
use lightair_platform::status_item::time_text;

use super::desk::Screen;
use super::inputs::image;
use super::make::{self, Job, Stage};
use super::surfaces::{self, Piece};
use super::{Notice, Quick, home, look};
use crate::ui::motion::{self, Curve, Eased};

const WIDE: f64 = 352.0;
/// Round its picture and between its rows.
const PAD: f64 = 8.0;
const PICTURE: f64 = WIDE - 2.0 * PAD - 2.0;
const BUTTON: f64 = 32.0;
/// The picture's height, whatever its shape.
const LEAST: f64 = 120.0;
const MOST: f64 = 222.0;
/// The row with its length and the way to close it, when there's no picture.
const BARE: f64 = 32.0;
/// What's between the picture and the buttons, with the room under it.
const LINE: f32 = 12.0;
const WORDS: f32 = 48.0;
/// From the display's edges, and between two.
const EDGE: f64 = 24.0;
const BETWEEN: f64 = 12.0;
/// The room around it for its shadow.
const AROUND: f64 = 40.0;
/// Left alone for this long it goes.
const ALONE: Duration = Duration::from_secs(10);
/// How long it says Copied.
const COPIED: Duration = Duration::from_secs(2);
/// How far the pointer goes with the button down before it's a drag.
const SLACK: f64 = 4.0;
/// How long it waits for its picture before it comes without.
const PATIENCE: Duration = Duration::from_millis(900);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Copy,
    Open,
    Find,
}

impl Want {
    const ALL: [Want; 3] = [Want::Copy, Want::Open, Want::Find];

    fn face(self) -> (&'static str, &'static str) {
        match self {
            Want::Copy => ("Copy", "copy"),
            Want::Open => ("Open", "play"),
            Want::Find => ("Find", "folder"),
        }
    }
}

pub struct Card {
    pub id: u64,
    pub job: Arc<Job>,
    /// Buttons pressed before the video was ready.
    pub wants: Vec<Want>,
    copied: Option<Instant>,
    /// Said over the buttons: it stopped early, and why.
    early: Option<SharedString>,
    /// The disk was full: no video is made by itself.
    full: bool,
    picture: Option<Arc<RenderImage>>,
    /// It has none: the recording's screen can't be read.
    bare: bool,
    /// The picture's own size.
    size: (u32, u32),
    /// Off the screen for another recording.
    away: bool,
    /// 1: in its place; 0: beyond the display's edge.
    slide: Eased,
    /// The room between its picture and its buttons.
    middle: Eased,
    /// It's on its way out.
    leaving: bool,
    /// The pointer last touched it then.
    touched: Instant,
    hot: bool,
    /// The button went down on its picture there.
    press: Option<Point<Pixels>>,
    dragging: bool,
    /// What was drawn: the stage and thousandths.
    drawn: (Stage, u32),
}

impl Card {
    fn aspect(&self) -> f64 {
        self.size.0.max(1) as f64 / self.size.1.max(1) as f64
    }

    fn picture_high(&self) -> f64 {
        if self.bare {
            return BARE;
        }
        (PICTURE / self.aspect()).clamp(LEAST, MOST).round()
    }

    /// The most it's high.
    fn high(&self) -> f64 {
        self.picture_high() + 3.0 * PAD + BUTTON + 2.0 + WORDS as f64
    }

    /// Two lines with a sign, over the buttons.
    fn words(&self) -> Option<(SharedString, SharedString)> {
        let time = time_text(self.job.duration_ms / 1000);
        if let Some(early) = &self.early {
            return Some((early.clone(), format!("The first {time} was kept.").into()));
        }
        match self.job.stage() {
            Stage::Failed(_) => {
                Some(("The video couldn't be made".into(), "The recording is safe in the Library.".into()))
            }
            _ => None,
        }
    }

    /// The video isn't there and won't be by itself.
    fn stuck(&self) -> bool {
        self.full && self.job.video().is_none() || matches!(self.job.stage(), Stage::Failed(_))
    }

    /// The line under its picture says how far the video is.
    fn lined(&self) -> bool {
        self.job.stage() == Stage::Making && self.wants.is_empty()
    }

    fn middle(&self) -> f32 {
        match (self.words().is_some(), self.lined()) {
            (true, _) => WORDS,
            (_, true) => LINE,
            _ => 0.0,
        }
    }

    /// It stays although nobody touches it.
    fn held(&self) -> bool {
        self.hot || self.dragging || !self.wants.is_empty()
    }
}

/// Where the cards are on their display: a window from its left edge to beyond their shadow.
pub fn cards_at(cards: &[&Card], s: &Screen) -> Frame {
    let u = s.unit;
    let high: f64 = cards.iter().map(|c| c.high()).sum::<f64>() + BETWEEN * cards.len().saturating_sub(1) as f64;
    let (w, h) = ((EDGE + WIDE + AROUND) * u, (high + EDGE + AROUND) * u);
    let h = h.min(s.work.h);
    Frame::new(s.work.x, (s.work.y + s.work.h - h).round(), w.round(), h.round())
}

/// Where a notice as large as `n` (its own room for a shadow, `around`, included) goes over the cards.
pub fn over_cards(cards: &[&Card], n: Frame, around: f64, s: &Screen) -> Frame {
    let u = s.unit;
    let low = WORDS as f64 - cards.first().map_or(0.0, |c| c.middle() as f64);
    let top = cards_at(cards, s).y + (AROUND + low) * u;
    Frame::new(s.work.x + (EDGE - around) * u, (top - (BETWEEN - around) * u - n.h).round(), n.w, n.h)
}

impl Quick {
    /// The cards on the screen, the newest last.
    pub fn cards_shown(&self) -> Vec<&Card> {
        let shown = self.cards.iter().filter(|c| !c.away);
        // (on a low display only as many as there's room for)
        let Some(s) = self.desk.screens.get(self.recorded_on).or(self.desk.screens.first()) else { return Vec::new() };
        let room = s.work.h / s.unit - EDGE;
        let mut high = 0.0;
        let mut cards: Vec<&Card> = Vec::new();
        for c in shown.rev() {
            high += c.high() - WORDS as f64 + BETWEEN;
            if !cards.is_empty() && high > room {
                break;
            }
            cards.push(c);
        }
        cards.reverse();
        cards
    }

    /// Shows a recording's card. `early`: why it ended by itself.
    pub(super) fn show_card(&mut self, job: Arc<Job>, early: Option<SharedString>, full: bool, cx: &mut Context<Self>) {
        if self.desk.screens.is_empty() {
            self.desk.look();
        }
        job.back();
        self.cards.retain(|c| !Arc::ptr_eq(&c.job, &job) && c.job.folder != job.folder);
        // an earlier one is there only while something asked of it isn't done
        for c in &mut self.cards {
            c.away = c.wants.is_empty();
        }
        let gone: Vec<Card> = self.cards.extract_if(.., |c| c.away).collect();
        gone.iter().for_each(|c| c.job.left());
        self.said += 1;
        let id = self.said;
        let now = Instant::now();
        let card = Card {
            id,
            drawn: (job.stage(), 0),
            job: job.clone(),
            wants: Vec::new(),
            copied: None,
            early,
            full,
            picture: None,
            bare: false,
            size: (16, 9),
            away: true,
            slide: Eased::new(0.0).with(motion::SLOW, Curve::Out),
            middle: Eased::new(0.0).with(motion::BASE, Curve::InOut),
            leaving: false,
            touched: now,
            hot: false,
            press: None,
            dragging: false,
        };
        self.cards.push(card);
        let (tx, still) = futures_channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(job.still().cloned());
        });
        cx.spawn(async move |this, cx| {
            // (its picture is there a moment later: it comes with it, so nothing pops in)
            let late = cx.background_executor().timer(PATIENCE);
            let still = match futures_util::future::select(still, std::pin::pin!(late)).await {
                futures_util::future::Either::Left((still, _)) => still.ok().flatten(),
                futures_util::future::Either::Right((_, still)) => {
                    let _ = this.update(cx, |q, cx| q.card_in(id, cx));
                    still.await.ok().flatten()
                }
            };
            let _ = this.update(cx, |q, cx| {
                if let Some(c) = q.cards.iter_mut().find(|c| c.id == id) {
                    c.bare = still.is_none();
                    if let Some(mut px) = still {
                        c.size = px.dimensions();
                        let (w, h) = c.size;
                        px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
                        c.picture = image(px.into_raw(), w, h);
                    }
                }
                q.card_in(id, cx);
            });
        })
        .detach();
        self.follow_cards(cx);
    }

    /// Slides a card in.
    fn card_in(&mut self, id: u64, cx: &mut Context<Self>) {
        let busy = self.recording_now();
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == id) {
            let now = Instant::now();
            if !c.leaving {
                c.away = busy;
                c.middle.jump(c.middle());
                c.slide.toward(1.0, now);
                c.touched = now;
            }
        }
        self.redraw(&[Piece::Cards], cx);
        self.sync(cx);
    }

    fn recording_now(&self) -> bool {
        !matches!(self.phase, super::Phase::Ready | super::Phase::Bar)
    }

    /// Another recording begins: they go; what was asked of them still happens.
    pub(super) fn hide_cards(&mut self, cx: &mut Context<Self>) {
        for c in &mut self.cards {
            c.away = true;
            c.slide.jump(0.0);
        }
        let gone: Vec<Card> = self.cards.extract_if(.., |c| c.wants.is_empty()).collect();
        gone.iter().for_each(|c| c.job.left());
        self.sync(cx);
    }

    /// The last recording's card, from the icon's menu.
    pub(super) fn show_last(&mut self, cx: &mut Context<Self>) {
        let there = self.cards.iter_mut().find(|c| !c.away && Some(&c.job.folder) == self.kept.last.as_ref());
        if let Some(c) = there {
            c.touched = Instant::now();
            return self.keep_card(cx);
        }
        let last = self.kept.last.clone();
        let Some(job) = last.and_then(|l| Job::of(&l, self.kept.last_video.as_deref())) else {
            return self.say(Notice::warning("The last recording isn't there any more", None), cx);
        };
        // (its video wasn't made: the disk was full then, or Lightair quit)
        if job.video().is_none() {
            if !self.kept.pending.contains(&job.folder) {
                self.kept.pending.push(job.folder.clone());
                self.kept.save();
            }
            job.make();
        }
        self.show_card(job, None, false, cx);
    }

    /// Whether there's a last recording to show.
    pub fn has_last(&self) -> bool {
        self.kept.last.as_ref().is_some_and(|l| l.exists()) || self.kept.last_video.as_ref().is_some_and(|v| v.exists())
    }

    /// One on its way out that's wanted after all stays.
    fn keep_card(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        for c in self.cards.iter_mut().filter(|c| c.leaving) {
            c.leaving = false;
            c.job.back();
            c.slide.toward(1.0, now);
        }
        self.redraw(&[Piece::Cards], cx);
    }

    fn let_go_of(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == id) {
            c.leaving = true;
            c.hot = false;
            c.slide.toward(0.0, Instant::now());
        }
        self.redraw(&[Piece::Cards], cx);
    }

    /// Looks after the cards while there are any; draws only what changed.
    fn follow_cards(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.minding, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let on = this.update(cx, |q, cx| {
                    q.mind_cards(cx);
                    q.minding = !q.cards.is_empty();
                    q.minding
                });
                if !on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn mind_cards(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let mut draw = false;
        let mut todo: Vec<(u64, Want)> = Vec::new();
        let mut alone = Vec::new();
        for c in &mut self.cards {
            let stage = c.job.stage();
            // (as fine as it's drawn: the line's 334 points, a button's whole percent)
            let step = if c.wants.is_empty() { 3 } else { 10 };
            let seen = (stage.clone(), c.job.done() / step);
            if seen != c.drawn {
                c.drawn = seen;
                draw |= !c.away;
            }
            match stage {
                Stage::Made(_) => todo.extend(c.wants.drain(..).map(|w| (c.id, w))),
                Stage::Failed(_) => c.wants.clear(),
                _ => {}
            }
            if c.copied.is_some_and(|t| t.elapsed() > COPIED) {
                c.copied = None;
                draw = true;
            }
            if c.held() {
                c.touched = now;
            }
            if !c.away && !c.leaving && c.slide.value(now) >= 1.0 && c.touched.elapsed() > ALONE {
                alone.push(c.id);
            }
        }
        for (id, want) in todo {
            self.do_want(id, want, cx);
        }
        for id in alone {
            self.let_go_of(id, cx);
        }
        let over = |c: &mut Card| {
            let out = c.leaving && !c.slide.moving(now);
            // (hidden by another recording, and nothing is left to do for it)
            out || c.away && c.slide.value(now) == 0.0 && c.wants.is_empty() && c.touched.elapsed() > PATIENCE * 3
        };
        let gone: Vec<Card> = self.cards.extract_if(.., over).collect();
        if !gone.is_empty() {
            for c in gone {
                c.job.left();
                if let Some(old) = c.picture {
                    cx.defer(move |cx| cx.drop_image(old, None));
                }
            }
            self.sync(cx);
            draw = true;
        }
        if draw {
            self.redraw(&[Piece::Cards], cx);
        }
    }

    /// One of its first three buttons.
    pub(super) fn want(&mut self, id: u64, want: Want, cx: &mut Context<Self>) {
        let Some(c) = self.cards.iter_mut().find(|c| c.id == id) else { return };
        c.touched = Instant::now();
        if c.job.video().is_some() {
            return self.do_want(id, want, cx);
        }
        if !c.wants.contains(&want) {
            c.wants.push(want);
        }
        c.job.ask();
        self.redraw(&[Piece::Cards], cx);
    }

    fn do_want(&mut self, id: u64, want: Want, cx: &mut Context<Self>) {
        let made_up = self.desk.made.is_some();
        let Some(c) = self.cards.iter_mut().find(|c| c.id == id) else { return };
        let Some(video) = c.job.video() else { return };
        if !video.is_file() {
            return self.say(Notice::warning("The video was moved or deleted", None), cx);
        }
        let done = match want {
            Want::Copy => {
                let copied = copy(&video, made_up);
                if copied {
                    c.copied = Some(Instant::now());
                }
                copied
            }
            _ if made_up => {
                tracing::info!(?want, ?video, "CHECK quick card");
                true
            }
            Want::Open => {
                cx.open_with_system(&video);
                true
            }
            Want::Find => lightair_platform::files::reveal(&video).is_ok(),
        };
        if !done {
            self.say(Notice::warning(format!("{} didn't work", want.face().0), None), cx);
        }
        self.redraw(&[Piece::Cards], cx);
    }

    /// Edit: Lightair at its Editor with the recording as a project of its own.
    pub(super) fn edit(&mut self, id: u64, cx: &mut Context<Self>) {
        self.read_again(id);
        let Some(c) = self.cards.iter().find(|c| c.id == id) else { return };
        let job = c.job.clone();
        job.keep_parts();
        self.let_go_of(id, cx);
        cx.defer(move |cx| home::edit(job, cx));
    }

    /// A recording whose video couldn't be made is read from its files again: what was wrong with them
    /// may be put right.
    fn read_again(&mut self, id: u64) {
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == id)
            && matches!(c.job.stage(), Stage::Failed(_))
            && let Some(fresh) = Job::of(&c.job.folder, None)
        {
            c.job = fresh;
        }
    }

    pub(super) fn try_again(&mut self, id: u64, cx: &mut Context<Self>) {
        self.read_again(id);
        let Some(c) = self.cards.iter_mut().find(|c| c.id == id) else { return };
        c.touched = Instant::now();
        c.job.make();
        self.redraw(&[Piece::Cards], cx);
    }

    fn card_hover(&mut self, id: u64, on: bool, cx: &mut Context<Self>) {
        let Some(c) = self.cards.iter_mut().find(|c| c.id == id) else { return };
        c.hot = on;
        c.touched = Instant::now();
        if on && c.leaving {
            self.keep_card(cx);
        }
    }

    /// The pointer moved with the button down on a card's picture: far enough, it drags the video out.
    fn card_drag(&mut self, to: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let made_up = self.desk.made.is_some();
        let Some(c) = self.cards.iter_mut().find(|c| c.press.is_some()) else { return };
        let Some(from) = c.press else { return };
        if f32::from(to.x - from.x).hypot(f32::from(to.y - from.y)) < SLACK as f32 {
            return;
        }
        c.press = None;
        let Some(video) = c.job.video().filter(|v| v.is_file()) else { return };
        let (id, picture) = (c.id, c.job.still().and_then(ghost));
        c.dragging = true;
        self.redraw(&[Piece::Cards], cx);
        if made_up {
            // (a check never drags anything out)
            tracing::info!(?video, "CHECK quick card drag");
            return;
        }
        let Some(handle) = surfaces::handle_of(window) else { return };
        let me = cx.entity().downgrade();
        let app = cx.to_async();
        cx.defer(move |cx| {
            let over = {
                let me = me.clone();
                move |_| {
                    let _ = app.clone().update(|cx| me.update(cx, |q, cx| q.drag_over(id, cx)));
                }
            };
            if !lightair_platform::drag_file::start(&handle, &video, picture, over) {
                let _ = me.update(cx, |q, cx| q.drag_over(id, cx));
            }
        });
    }

    /// For a check: each card's video, what waits for it and whether it shows.
    #[cfg(feature = "test-hooks")]
    pub(super) fn cards_state(&self) -> Vec<String> {
        let of = |c: &Card| {
            format!("{:?} {} {:?} away {} leaving {}", c.job.stage(), c.job.done(), c.wants, c.away, c.leaving)
        };
        self.cards.iter().map(of).collect()
    }

    pub(super) fn drag_over(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == id) {
            c.dragging = false;
            // (the button's release went to the drag, and the pointer may be anywhere)
            c.hot = false;
            c.touched = Instant::now();
        }
        self.redraw(&[Piece::Cards], cx);
    }
}

/// Puts the video on the clipboard; a check, on a pasteboard of its own.
fn copy(video: &Path, made_up: bool) -> bool {
    #[cfg(all(feature = "test-hooks", target_os = "macos"))]
    if made_up {
        let copied = lightair_platform::clipboard::copy_file_to(video, "lightair.check");
        tracing::info!(copied, ?video, "CHECK quick card copy");
        return copied;
    }
    !made_up && lightair_platform::clipboard::copy_file(video)
}

/// The picture under the pointer while it's dragged: small, its corners round.
fn ghost(still: &::image::RgbaImage) -> Option<lightair_platform::drag_file::Picture> {
    let (w, h) = still.dimensions();
    let wide = 320u32.min(w);
    let high = (wide * h / w.max(1)).max(1);
    let mut small = ::image::imageops::thumbnail(still, wide, high);
    let r = 14.0f32;
    for (x, y, p) in small.enumerate_pixels_mut() {
        let edge = |v: u32, of: u32| (r - v as f32 - 0.5).max(v as f32 + 0.5 - (of as f32 - r)).max(0.0);
        let out = edge(x, wide).hypot(edge(y, high)) - r;
        p[3] = (255.0 * (0.5 - out).clamp(0.0, 1.0) * 0.96) as u8;
    }
    Some(lightair_platform::drag_file::Picture {
        width: wide as usize,
        height: high as usize,
        rgba: small.into_raw(),
        scale: 2.0,
        grab: (wide as f64 / 4.0, high as f64 / 4.0),
    })
}

// ---------------------------------------------------------------- drawn

pub struct Cards {
    quick: Entity<Quick>,
}

impl Cards {
    pub fn new(quick: Entity<Quick>, cx: &mut Context<Self>) -> Cards {
        surfaces::follow(&quick, Piece::Cards, cx);
        Cards { quick }
    }
}

fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// One of the buttons, all as wide as each other. `filled`: a share of it, for a percentage.
fn button(
    id: (&'static str, u64),
    icon: Option<&str>,
    label: SharedString,
    filled: Option<f32>,
    done: bool,
) -> Stateful<Div> {
    let colour = if done { look::green() } else { look::text() };
    let fill = filled.map(|f| div().absolute().left_0().top_0().bottom_0().w(relative(f)).bg(rgb(0x4A4A55)));
    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(BUTTON as f32))
        .rounded(px(8.))
        .overflow_hidden()
        .cursor_pointer()
        .bg(if filled.is_some() { look::hot() } else { look::chosen() })
        .border_1()
        .border_color(if done { look::green() } else { transparent_black() })
        .when(filled.is_none() && !done, |d| d.hover(|s| s.bg(look::hot())))
        .children(fill)
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_size(px(12.5))
                .line_height(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tabular())
                .whitespace_nowrap()
                .text_color(colour)
                .children(icon.map(|i| look::icon(i, 14., colour)))
                .child(label),
        )
}

impl Cards {
    fn on<F>(&self, f: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<F>
    where
        F: Fn(&mut Quick, &mut Context<Quick>) + 'static,
    {
        let quick = self.quick.clone();
        move |_, _, cx| quick.update(cx, |q, cx| f(q, cx))
    }

    fn buttons(&self, c: &Card) -> Div {
        let id = c.id;
        let row = div().flex().flex_none().gap(px(6.));
        let edit = button(("quick-card-edit", id), Some("pencil"), "Edit".into(), None, false)
            .on_click(self.on(move |q, cx| q.edit(id, cx)));
        if c.stuck() {
            let first = if c.full {
                let folder = c.job.folder.clone();
                button(("quick-card-library", id), None, "Library".into(), None, false).on_click(self.on(
                    move |q, cx| {
                        q.let_go_of(id, cx);
                        let folder = folder.clone();
                        cx.defer(move |cx| home::show_recording(&folder, cx));
                    },
                ))
            } else {
                button(("quick-card-again", id), None, "Try again".into(), None, false)
                    .on_click(self.on(move |q, cx| q.try_again(id, cx)))
            };
            return row.child(first).child(edit);
        }
        let done = c.job.done();
        row.children(Want::ALL.map(|want| {
            let (label, icon) = want.face();
            let at = (label, id);
            let b = if c.wants.contains(&want) {
                button(at, Some(icon), format!("{} %", done / 10).into(), Some(done as f32 / 1000.0), false)
            } else if want == Want::Copy && c.copied.is_some() {
                button(at, Some("check"), "Copied".into(), None, true)
            } else {
                button(at, Some(icon), label.into(), None, false)
            };
            b.on_click(self.on(move |q, cx| q.want(id, want, cx)))
        }))
        .child(edit)
    }

    fn picture(&self, c: &Card) -> Stateful<Div> {
        let high = c.picture_high() as f32;
        let (id, quick) = (c.id, self.quick.clone());
        let dark = || div().bg(rgba(0x0C0C0EDB)).text_color(look::white()).flex().items_center().justify_center();
        let ready = c.job.video().is_some();
        // (its own shape: one that's very wide or tall has the card's colour beside it)
        let k = (PICTURE as f32 / c.size.0.max(1) as f32).min(high / c.size.1.max(1) as f32);
        let (w, h) = (c.size.0 as f32 * k, c.size.1 as f32 * k);
        let shown = c.picture.clone().map(|p| {
            img(ImageSource::Render(p)).flex_none().w(px(w)).h(px(h)).rounded(px(8.)).opacity(if c.dragging {
                0.35
            } else {
                1.0
            })
        });
        div()
            .id(("quick-card-picture", id))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w_full()
            .h(px(high))
            .rounded(px(8.))
            .when(!c.bare, |d| d.bg(rgb(0x121214)).overflow_hidden())
            .when(ready, |d| d.cursor_grab())
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                quick.update(cx, |q, cx| {
                    if let Some(c) = q.cards.iter_mut().find(|c| c.id == id) {
                        c.press = Some(e.position);
                    }
                    // (it follows the pointer from here)
                    q.redraw(&[Piece::Cards], cx);
                });
            })
            .children(shown)
            .child(
                dark()
                    .id(("quick-card-close", id))
                    .absolute()
                    .left(px(if c.bare { 0. } else { 7. }))
                    .top(px(if c.bare { 2. } else { 7. }))
                    .size(px(24.))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x2C2C31)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(look::icon("x", 13., look::white()))
                    .on_click(self.on(move |q, cx| q.let_go_of(id, cx))),
            )
            .child(
                dark()
                    .absolute()
                    .right(px(7.))
                    .top(px(if c.bare { 4. } else { 9. }))
                    .h(px(20.))
                    .px(px(7.))
                    .rounded(px(5.))
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .font_features(tabular())
                    .child(time_text(c.job.duration_ms / 1000)),
            )
    }

    fn card(&self, c: &Card, middle: f32) -> Stateful<Div> {
        let (id, quick) = (c.id, self.quick.clone());
        let part = c.job.done() as f32 / 1000.0;
        let between = match c.words() {
            Some((title, line)) => div()
                .flex()
                .items_start()
                .gap(px(9.))
                .px(px(4.))
                .pt(px(2.))
                .child(div().pt(px(1.)).child(look::icon("triangle-alert", 16., look::amber())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().truncate().line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(look::text_quiet())
                                .child(line),
                        ),
                ),
            None => div().child(
                div()
                    .h(px(4.))
                    .w_full()
                    .rounded_full()
                    .bg(look::line())
                    .child(div().h_full().w(relative(part)).rounded_full().bg(look::white())),
            ),
        };
        let pad = PAD as f32;
        div()
            .id(("quick-card", id))
            .occlude()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(WIDE as f32))
            .p(px(pad))
            .rounded(px(15.))
            .bg(look::bar())
            .border_1()
            .border_color(look::line())
            .shadow(look::shadow())
            .on_hover(move |on, _, cx| quick.update(cx, |q, cx| q.card_hover(id, *on, cx)))
            .child(self.picture(c))
            .child(div().h(px(pad)).flex_none())
            .child(div().flex_none().h(px(middle)).overflow_hidden().child(between))
            .child(self.buttons(c))
    }
}

impl Render for Cards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        surfaces::drawn(Piece::Cards);
        let now = Instant::now();
        let mut moving = false;
        self.quick.update(cx, |q, _| {
            for c in q.cards.iter_mut().filter(|c| !c.away) {
                let to = c.middle();
                c.middle.toward(to, now);
                moving |= c.middle.moving(now) || c.slide.moving(now);
            }
        });
        if moving {
            window.request_animation_frame();
        }
        let q = self.quick.read(cx);
        let cards = q.cards_shown();
        let pressed = q.cards.iter().any(|c| c.press.is_some());
        let out = (EDGE + WIDE + AROUND) as f32;
        let mut col = div().absolute().left_0().bottom(px(EDGE as f32)).flex().flex_col().gap(px(BETWEEN as f32));
        for c in cards {
            let left = EDGE as f32 - out * (1.0 - c.slide.value(now));
            col = col.child(div().ml(px(left)).child(self.card(c, c.middle.value(now))));
        }
        let follow = self.quick.clone();
        look::piece(cx).overflow_hidden().child(col).when(pressed, |d| {
            d.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let q = follow.clone();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble && e.dragging() {
                                q.update(cx, |q, cx| q.card_drag(e.position, window, cx));
                            }
                        });
                        let q = follow.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                q.update(cx, |q, _| q.cards.iter_mut().for_each(|c| c.press = None));
                            }
                        });
                    },
                )
                .absolute(),
            )
        })
    }
}

impl Quick {
    /// Videos were made or parts let go: the Library reads it, and what's still to do is remembered.
    pub(super) fn after_videos(&mut self, cx: &mut Context<Self>) {
        let Some(made) = make::news() else { return };
        cx.defer(home::library_changed);
        if let Some((_, video)) = made.into_iter().rev().find(|(folder, _)| Some(folder) == self.kept.last.as_ref()) {
            self.kept.last_video = Some(video);
        }
        self.kept
            .pending
            .retain(|f| super::after::Mark::read(f).is_some_and(|m| m.video.is_none() || !(m.raw || m.keep)));
        self.kept.save();
        self.show_icon(cx);
    }
}
