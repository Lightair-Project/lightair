//! The recording itself: the countdown while the recorder gets ready, its time, pausing, starting
//! over, throwing it away and stopping.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_host::quick_take::{self, Camera, CameraFrom, Finished, Mic, QuickTake, Setup, SoundFrom, State};
use lightair_platform::status_item::time_text;

use super::surfaces::{self, Piece};
use super::{Ask, Notice, Phase, Quick, after};
use crate::permissions::State as Permission;

/// The countdown.
const COUNT: u64 = 3;
/// How long the recorder may take beyond it.
const PATIENCE: Duration = Duration::from_secs(20);

thread_local! {
    /// The recording going on or being finished, for quitting: that's asked by the system too, with
    /// no toolkit to ask through. With where it's filed.
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

struct Current {
    take: Arc<QuickTake>,
    raw: bool,
    workspace: Option<std::path::PathBuf>,
}

/// A recording is on (paused, or its files being finished, too): quitting asks first.
pub fn busy() -> bool {
    quick_take::running()
}

/// Stops it, if there's one: [`busy`] says when its files are whole.
pub fn stop_now() {
    CURRENT.with_borrow(|c| {
        if let Some(c) = c {
            c.take.stop();
        }
    });
}

/// Lightair is quitting: a recording just stopped is put in the Library, and the icon goes.
pub fn settle() {
    if let Some(c) = CURRENT.take() {
        c.take.stop();
        c.take.wait(Duration::from_secs(10));
        if let State::Done(f) = c.take.status().state {
            after::file(&f, c.raw, c.workspace.as_deref());
            // (its video is made after the next start)
            let mut kept = super::kept::Kept::load();
            (kept.last, kept.last_video) = (Some(f.folder.clone()), None);
            kept.pending.push(f.folder);
            kept.save();
        }
    }
    super::make::settle();
    super::icon::show_desktop_icons_again();
    surfaces::drop_icon();
}

impl Quick {
    /// Record was pressed, or Return.
    pub fn record(&mut self, cx: &mut Context<Self>) {
        if self.phase != Phase::Bar || !self.can_record() || self.prompting.is_some() {
            return;
        }
        // asked once, the first time: without it the recording has no clicks to zoom in on
        let ask = !self.kept.zooms_asked && self.allowed.input != Permission::Allowed && !cfg!(windows);
        if ask && self.ask != Some(Ask::Zooms) {
            self.menu = None;
            self.ask = Some(Ask::Zooms);
            self.redraw_all(cx);
            return self.sync(cx);
        }
        self.ask = None;
        self.count_down(cx);
    }

    /// Not now: recorded without them, and not asked again.
    pub fn no_zooms(&mut self, cx: &mut Context<Self>) {
        self.kept.zooms_asked = true;
        self.record(cx);
    }

    fn setup(&mut self) -> Option<Setup> {
        let mut setup = Setup::new(lightair_platform::paths::recordings_dir(), self.target()?);
        if let Some(camera) = self.camera() {
            // (the bubble's own pictures: the camera is opened once)
            let from = match self.eye.as_ref().and_then(|e| Some((e.hub()?, e.rate))) {
                Some((hub, rate)) => CameraFrom::Fed(hub, rate),
                None => CameraFrom::Device(camera.id.clone()),
            };
            let bubble = self.recorded_bubble()?;
            setup.camera = Some(Camera { from, height: Some(1080), bubble, effects: Vec::new() });
        }
        setup.mic = self.mic().map(|m| Mic(SoundFrom::Device { id: m.id, channel: None }));
        setup.system_sound = self.sound_on();
        setup.look = super::style::Style::kept().screen;
        #[cfg(feature = "test-hooks")]
        if self.desk.made.is_some() {
            super::check::feed(&mut setup);
        }
        Some(setup)
    }

    fn count_down(&mut self, cx: &mut Context<Self>) {
        self.keep_choice();
        let Some(setup) = self.setup() else { return };
        if self.eye.is_none() {
            // (the recorder opens it: ours, still opening, isn't needed)
            self.opening = None;
        }
        self.take = Some(Arc::new(QuickTake::ready(setup)));
        self.recorded_on = self.lit.screen();
        self.warned = 0;
        self.seconds = 0;
        self.count(cx);
    }

    fn count(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Counting(Instant::now());
        self.hide_cards(cx);
        self.menu = None;
        self.bubble_hot = false;
        self.readable.1 = 0;
        self.tick_on(cx);
        self.redraw_all(cx);
        self.sync(cx);
        self.show_icon(cx);
    }

    /// The number the countdown shows.
    pub fn count_left(&self) -> u32 {
        let Phase::Counting(since) = self.phase else { return 0 };
        COUNT.saturating_sub(since.elapsed().as_secs()).max(1) as u32
    }

    /// Cancelled in the countdown: back to the bar.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        self.throw_away(false, cx);
        self.bar_again(cx);
    }

    /// Back to the bar as it was.
    fn bar_again(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Bar;
        self.open_eye(cx);
        self.open_ears();
        self.tick_on(cx);
        self.redraw_all(cx);
        self.sync(cx);
        self.show_icon(cx);
    }

    /// Looks at the recorder; how soon to look again.
    pub(super) fn follow_take(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let Some(take) = self.take.clone() else {
            self.phase = Phase::Ready;
            return None;
        };
        let status = take.status();
        match &status.state {
            State::Failed(why) => {
                let why = why.clone();
                self.failed(why, cx);
                return None;
            }
            State::Done(f) => {
                let f = f.clone();
                self.finished(f, cx);
                return None;
            }
            State::Discarded => {
                self.over(cx);
                return None;
            }
            _ => {}
        }
        match self.phase {
            Phase::Counting(since) => {
                let left = self.count_left();
                // (so it's known by the end whether the small time is needed)
                self.look_at_icon();
                if since.elapsed() >= Duration::from_secs(COUNT) {
                    match status.state {
                        State::Ready => return Some(self.begin(&take, cx)),
                        // (it's still opening: the 1 stays)
                        _ if since.elapsed() > PATIENCE => {
                            self.throw_away(false, cx);
                            self.failed("The recording couldn't get ready.".into(), cx);
                            return None;
                        }
                        _ => {}
                    }
                }
                if self.seconds != left as u64 {
                    self.seconds = left as u64;
                    self.redraw(&[Piece::Count], cx);
                    self.show_icon(cx);
                }
                // to the next number, or often once it should begin
                let next = Duration::from_secs(1) - Duration::from_nanos(since.elapsed().subsec_nanos() as u64);
                let begins = since.elapsed() + next >= Duration::from_secs(COUNT);
                Some(if since.elapsed() >= Duration::from_secs(COUNT) {
                    Duration::from_millis(5)
                } else if begins {
                    next
                } else {
                    next + Duration::from_millis(2)
                })
            }
            Phase::Recording | Phase::Paused => {
                if status.state == State::Stopping {
                    // (it ended by itself: the window closed, the display went, the disk is full)
                    self.phase = Phase::Stopping;
                    self.menu = None;
                    self.sync(cx);
                    return Some(Duration::from_millis(30));
                }
                let seconds = status.elapsed.as_secs();
                let readable = self.look_at_icon();
                if self.seconds != seconds || readable {
                    self.seconds = seconds;
                    // (the small time stays on a display that's there)
                    self.desk.look();
                    self.redraw(&[Piece::Pill], cx);
                    self.sync(cx);
                    self.show_icon(cx);
                }
                if status.wrong.len() > self.warned {
                    self.warned = status.wrong.len();
                    if let Some(why) = status.wrong.last() {
                        self.say(Notice::warning("Still recording", Some(why.clone())), cx);
                    }
                }
                let to_next = 1000 - status.elapsed.subsec_millis() as u64;
                let paused = self.phase == Phase::Paused;
                Some(Duration::from_millis(if paused { 250 } else { to_next.clamp(10, 250) }))
            }
            _ => Some(Duration::from_millis(30)),
        }
    }

    fn begin(&mut self, take: &Arc<QuickTake>, cx: &mut Context<Self>) -> Duration {
        if let Err(why) = take.start() {
            tracing::warn!(%why, "quick record: it couldn't begin");
            return Duration::from_millis(5);
        }
        CURRENT.set(Some(Current { take: take.clone(), raw: self.kept.raw, workspace: super::home::workspace(cx) }));
        self.phase = Phase::Recording;
        self.seconds = 0;
        self.ears.clear();
        self.redraw_all(cx);
        self.sync(cx);
        self.show_icon(cx);
        Duration::from_millis(100)
    }

    pub fn pause_or_resume(&mut self, cx: &mut Context<Self>) {
        let Some(take) = &self.take else { return };
        match self.phase {
            Phase::Recording => {
                take.pause();
                self.phase = Phase::Paused;
            }
            Phase::Paused => {
                take.resume();
                self.phase = Phase::Recording;
            }
            _ => return,
        }
        self.redraw(&[Piece::Pill], cx);
        self.sync(cx);
        self.show_icon(cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let (Phase::Recording | Phase::Paused, Some(take)) = (self.phase, &self.take) else { return };
        take.stop();
        self.phase = Phase::Stopping;
        self.menu = None;
        self.sync(cx);
        self.show_icon(cx);
    }

    /// What's recorded goes to the Trash, and it counts down again.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let (Phase::Recording | Phase::Paused, Some(take)) = (self.phase, &self.take) else { return };
        take.restart();
        CURRENT.set(None);
        // (a window may have moved since)
        self.follow_window(cx);
        self.count(cx);
    }

    pub fn discard(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Recording | Phase::Paused) {
            return;
        }
        self.throw_away(true, cx);
        self.phase = Phase::Ready;
        self.over(cx);
    }

    /// Lets the take go on a thread, what's recorded into the Trash (`said`: it's said).
    fn throw_away(&mut self, said: bool, cx: &mut Context<Self>) {
        CURRENT.set(None);
        let Some(take) = self.take.take() else { return };
        take.discard();
        let gone = cx.background_executor().spawn(async move {
            take.wait(Duration::from_secs(20));
            match take.status().state {
                State::Failed(why) => Some(why),
                _ => None,
            }
        });
        cx.spawn(async move |this, cx| {
            let failed = gone.await;
            let _ = this.update(cx, |q, cx| match failed {
                Some(why) => q.say(Notice::warning("It couldn't be discarded", Some(why)), cx),
                None if said => {
                    let bin = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
                    q.say(Notice::new(format!("Moved to the {bin}"), None), cx)
                }
                None => {}
            });
        })
        .detach();
    }

    /// It couldn't be made ready, or go on.
    fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        CURRENT.set(None);
        self.drop_take();
        if matches!(self.phase, Phase::Counting(_)) {
            self.bar_again(cx);
        } else {
            self.over(cx);
        }
        self.say(Notice::warning("It couldn't be recorded", Some(why)), cx);
    }

    fn finished(&mut self, f: Finished, cx: &mut Context<Self>) {
        CURRENT.set(None);
        self.drop_take();
        self.over(cx);
        self.after(f, cx);
    }

    /// Nothing is being recorded any more.
    fn over(&mut self, cx: &mut Context<Self>) {
        self.drop_take();
        self.phase = Phase::Ready;
        self.menu = None;
        self.let_go();
        self.sync(cx);
        self.show_icon(cx);
    }

    fn drop_take(&mut self) {
        if let Some(take) = self.take.take() {
            // (it waits for its threads)
            std::thread::spawn(move || drop(take));
        }
    }

    // ------------------------------------------------------------ the icon while recording

    /// Whether the icon's time can be read, looked at each time round; whether that changed. The
    /// system says so a moment after the icon changes, so one look isn't believed.
    fn look_at_icon(&mut self) -> bool {
        let now = self.icon_reads();
        let (was, times) = self.readable;
        if now == was {
            self.readable.1 = 0;
            return false;
        }
        self.readable = if times >= 2 { (now, 0) } else { (was, times + 1) };
        self.readable.0 != was
    }

    fn icon_reads(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        if self.desk.made.is_some() {
            return super::check::icon_reads();
        }
        surfaces::icon_shows_time()
    }

    /// The small time is there when the icon can't be read.
    pub fn pill_wanted(&self) -> bool {
        !self.readable.0
    }

    /// The time so far: `0:42`.
    pub fn time(&self) -> String {
        time_text(self.seconds)
    }
}
