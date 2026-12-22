//! A quick recording's pointer, clicks and keys (`input.bin`, as a raw take keeps them), and where
//! what it records was on the desktop all along (`views.bin`): a window is followed as it's moved and
//! resized, so a click lands on what was clicked.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lightair_capture::Rect;
use lightair_capture::screen::{self, Target};
use lightair_model::Id;
use lightair_platform::input::{self, Event, Recorder, Sample};
use lightair_store::input_log::{self, Entry, Record};
use lightair_store::views;

use crate::clock::now_ns;
use crate::quick_clock::{At, FileClock};
use crate::quick_picture::Hub;

/// How often a display is looked for (it doesn't move, but it can go).
const DISPLAY_EVERY: Duration = Duration::from_millis(500);

/// How often the pointer is looked at, and how long without a move it's resting.
const SAMPLE: Duration = Duration::from_millis(8);
const STILL: Duration = Duration::from_millis(25);

pub struct Input {
    clock: Arc<FileClock>,
    recorder: Option<Recorder>,
    /// When the recorder began (the host clock).
    began: i64,
    log: input_log::Writer,
    views: views::Writer,
    source: Id,
    target: Target,
    hub: Arc<Hub>,
    /// Where the target is, and since when it hasn't been found.
    place: Option<Rect>,
    looked: Option<Instant>,
    gone: Option<Instant>,
    /// The log says where its screen is.
    framed: bool,
    /// Where the pointer was and how it looked, before the recording began or in a pause: written as
    /// it goes on.
    held: (Option<Entry>, Option<Entry>),
    /// The last place of the pointer written, and when.
    rested: Option<(Duration, Entry)>,
    flushed: Instant,
}

impl Input {
    /// Listens from now on; nothing is written until `clock` starts.
    pub fn ready(
        folder: &Path,
        source: Id,
        target: &Target,
        hub: &Arc<Hub>,
        clock: &Arc<FileClock>,
    ) -> std::io::Result<Input> {
        let began = now_ns() as i64;
        let recorder = Recorder::start(120);
        let log = input_log::Writer::create(&folder.join("input.bin"), recorder.listening)?;
        Ok(Input {
            clock: clock.clone(),
            recorder: Some(recorder),
            began,
            log,
            views: views::Writer::create(&folder.join(views::FILE))?,
            source,
            target: target.clone(),
            hub: hub.clone(),
            place: screen::place(target),
            looked: None,
            gone: None,
            framed: false,
            held: (None, None),
            rested: None,
            flushed: Instant::now(),
        })
    }

    /// Whether clicks and keys are listened to (else only the pointer is kept).
    pub fn listening(&self) -> bool {
        self.recorder.as_ref().is_some_and(|r| r.listening)
    }

    /// How long the target hasn't been there.
    pub fn gone_for(&self) -> Option<Duration> {
        self.gone.map(|g| g.elapsed())
    }

    /// Where the whole of the picture recorded is on the desktop: more than the window, when that's
    /// only part of the picture (it was resized).
    fn frame(&self) -> Option<views::Rect> {
        let p = self.place?;
        let t = self.hub.latest()?;
        let (kx, ky) = (p.width / t.content.width.max(1.0), p.height / t.content.height.max(1.0));
        let (x, y) = (p.x - t.content.x * kx, p.y - t.content.y * ky);
        Some((x as f32, y as f32, (t.size.0 as f64 * kx) as f32, (t.size.1 as f64 * ky) as f32))
    }

    fn look(&mut self) {
        let moves = matches!(self.target, Target::Window(_));
        if !moves && self.looked.is_some_and(|l| l.elapsed() < DISPLAY_EVERY) {
            return;
        }
        self.looked = Some(Instant::now());
        match screen::place(&self.target) {
            Some(p) => (self.place, self.gone) = (Some(p), None),
            None => {
                self.gone.get_or_insert_with(Instant::now);
            }
        }
    }

    /// Writes what has happened since the last time. Call it often: a window is where it was last
    /// looked at.
    pub fn tick(&mut self) -> std::io::Result<()> {
        let samples = self.recorder.as_ref().map(Recorder::take).unwrap_or_default();
        // (what's just been done was done where the window was)
        self.write(samples)?;
        self.look();
        if let (At::In(t), Some(frame)) = (self.clock.at(now_ns() as i64), self.frame()) {
            self.views.place(self.source, after(t), frame)?;
        }
        if self.flushed.elapsed() >= Duration::from_secs(1) {
            self.flushed = Instant::now();
            self.log.flush()?;
            self.views.flush()?;
        }
        Ok(())
    }

    fn write(&mut self, samples: Vec<Sample>) -> std::io::Result<()> {
        if !self.framed
            && self.clock.started().is_some()
            && let Some(f) = self.frame().or_else(|| self.clock.ended().map(|_| input::main_display()))
        {
            self.framed = true;
            let at = Duration::ZERO;
            self.log.write(&[
                Record { at, entry: Entry::Display { x: f.0, y: f.1 } },
                Record { at, entry: Entry::DisplaySize { w: f.2, h: f.3 } },
            ])?;
            self.views.place(self.source, at, f)?;
        }
        // keys typed in a password field are never written
        let secure = input::secure_input();
        let mut out = Vec::with_capacity(samples.len());
        for s in samples {
            let entry = entry(s.event);
            if secure && matches!(entry, Entry::KeyDown { .. } | Entry::KeyUp { .. }) {
                continue;
            }
            match self.clock.at(self.began + s.at.as_nanos() as i64) {
                At::In(t) => {
                    let at = after(t);
                    out.extend(self.held.0.take().map(|entry| Record { at, entry }));
                    out.extend(self.held.1.take().map(|entry| Record { at, entry }));
                    out.push(Record { at, entry });
                }
                At::Before | At::Paused(_) => match entry {
                    Entry::Move { .. } => self.held.0 = Some(entry),
                    Entry::Shape(_) => self.held.1 = Some(entry),
                    _ => {}
                },
                At::After => {}
            }
        }
        // where the pointer was as it began, though it hasn't moved since
        if let (At::In(t), (Some(_), _) | (_, Some(_))) = (self.clock.at(now_ns() as i64), self.held) {
            let at = if out.is_empty() && self.clock.pauses_ms().is_empty() { Duration::ZERO } else { after(t) };
            out.extend(
                [self.held.0.take(), self.held.1.take()].into_iter().flatten().map(|entry| Record { at, entry }),
            );
        }
        let out = self.with_rests(out);
        self.log.write(&out)
    }

    /// `records` with where the pointer rested until just before it moved again: a reader draws a
    /// straight line from one place to the next, however long it was still between them (or a pause
    /// hid it going there).
    fn with_rests(&mut self, records: Vec<Record>) -> Vec<Record> {
        let mut out = Vec::with_capacity(records.len());
        for r in records {
            if let Entry::Move { .. } = r.entry {
                if let Some((at, entry)) = self.rested
                    && r.at > at + STILL
                {
                    out.push(Record { at: r.at - SAMPLE, entry });
                }
                self.rested = Some((r.at, r.entry));
            }
            out.push(r);
        }
        out
    }

    /// The recording has ended: what's left of it.
    pub fn finish(mut self) -> std::io::Result<()> {
        let rest = self.recorder.take().map(Recorder::stop).unwrap_or_default();
        self.write(rest)?;
        self.log.flush()?;
        self.views.flush()
    }
}

fn after(ns: i64) -> Duration {
    Duration::from_nanos(ns.max(0) as u64)
}

fn entry(e: Event) -> Entry {
    match e {
        Event::Move { x, y } => Entry::Move { x, y },
        Event::Down { button, x, y } => Entry::Down { button, x, y },
        Event::Up { button, x, y } => Entry::Up { button, x, y },
        Event::Scroll { dx, dy } => Entry::Scroll { dx, dy },
        Event::KeyDown { code, modifiers } => Entry::KeyDown { code, modifiers },
        Event::KeyUp { code, modifiers } => Entry::KeyUp { code, modifiers },
        Event::Shape(s) => Entry::Shape(s as u8),
    }
}
