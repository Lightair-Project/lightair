//! When a canvas's frames are drawn: the canvas's own clock.
//!
//! The clock's time is cut into slots, one for each frame, on a grid that starts at the clock's zero
//! (`lightair_host::clock`) and never moves. Every slot gets one frame, and the frame is stamped with
//! its slot's time, so what records or streams the canvas has a picture for every slot, whatever the
//! screens and cameras do.
//!
//! A capture followed only says when within its slot a frame is drawn: as its picture comes, or at
//! the slot's end when none did. The slots' middles are moved, slowly and by at most half a frame, to
//! where the pictures come, so one that's a little early or late still falls in its own slot.

use std::time::{Duration, Instant};

use lightair_host::clock;

/// Slots drawn late, one right after another, before the ones missed are given up: a hitch that short
/// costs no picture.
const CATCH_UP: i64 = 2;
/// How far the middles move to where a picture came, for each one, and at most (parts of a frame).
const PULL: f64 = 0.05;
const MOST_PULL: f64 = 0.02;

/// A canvas's clock.
pub(crate) struct Beat {
    /// Frames a second, as a fraction.
    fps: (i128, i128),
    /// The slot being drawn (or waited for).
    slot: i64,
    /// Where the slots' middles are from the grid (ns): within half a frame.
    phase: f64,
}

/// When a slot's frame may be drawn.
pub(crate) struct Window {
    pub start: Instant,
    pub middle: Instant,
    pub end: Instant,
}

impl Beat {
    pub(crate) fn new(fps: (u32, u32)) -> Beat {
        let mut b = Beat { fps: tidy(fps), slot: 0, phase: 0.0 };
        b.restart();
        b
    }

    /// Goes on from the slot that is now (after a rest).
    pub(crate) fn restart(&mut self) {
        self.slot = self.slot_at(clock::now_ns() as i64);
    }

    fn period(&self) -> f64 {
        1e9 * self.fps.1 as f64 / self.fps.0 as f64
    }

    /// The slot being drawn, counted from the clock's zero.
    pub(crate) fn slot(&self) -> i64 {
        self.slot
    }

    /// Its time on the clock (ns), which its frame is stamped with.
    pub(crate) fn at_ns(&self) -> i64 {
        self.time(self.slot)
    }

    fn time(&self, slot: i64) -> i64 {
        // (rounded up: worked back, it's this slot's and not the end of the one before)
        let n = slot as i128 * self.fps.1 * 1_000_000_000;
        (n.div_euclid(self.fps.0) + i128::from(n.rem_euclid(self.fps.0) != 0)) as i64
    }

    /// The slot whose window `ns` is in.
    fn slot_at(&self, ns: i64) -> i64 {
        let of = |s: i64| self.time(s) as f64 + self.phase;
        let near = ((ns as f64 - self.phase) / self.period()).round() as i64;
        // (a long uptime in floating point may be a slot out)
        (near - 1..=near + 1)
            .min_by(|a, b| (of(*a) - ns as f64).abs().total_cmp(&(of(*b) - ns as f64).abs()))
            .unwrap_or(near)
    }

    /// On to the next slot, at the canvas's rate now; how many had to be given up because drawing was
    /// too far behind.
    pub(crate) fn advance(&mut self, fps: (u32, u32)) -> u32 {
        let now = clock::now_ns() as i64;
        if self.fps != tidy(fps) {
            *self = Beat { fps: tidy(fps), slot: 0, phase: 0.0 };
            self.slot = self.slot_at(now) + 1;
            return 0;
        }
        self.slot += 1;
        let behind = self.slot_at(now) - self.slot;
        if behind <= CATCH_UP {
            return 0;
        }
        self.slot += behind;
        behind as u32
    }

    /// The slot's window.
    pub(crate) fn window(&self) -> Window {
        let middle = self.time(self.slot) + self.phase as i64;
        let half = (self.period() / 2.0) as i64;
        Window {
            start: clock::instant_of(middle - half),
            middle: clock::instant_of(middle),
            end: clock::instant_of(middle + half),
        }
    }

    /// The capture followed had a new picture in this slot, which came at `came` (or before the slot
    /// began): the middles move a little towards it.
    pub(crate) fn came(&mut self, came: Instant) {
        let period = self.period();
        let off = (clock::ns_of(came) - self.at_ns()) as f64 - self.phase;
        let most = period * MOST_PULL;
        self.phase += (off.clamp(-period / 2.0, period / 2.0) * PULL).clamp(-most, most);
        // (a source a little faster or slower than the canvas: now and then a slot repeats a picture, or
        // one of its pictures isn't shown)
        if self.phase >= period / 2.0 {
            self.phase -= period;
        } else if self.phase < -period / 2.0 {
            self.phase += period;
        }
    }
}

fn tidy((num, den): (u32, u32)) -> (i128, i128) {
    let fps = f64::from(num) / f64::from(den.max(1));
    if (1.0..=240.0).contains(&fps) { (i128::from(num), i128::from(den.max(1))) } else { (60, 1) }
}

/// Whether a view drawn every `period` is drawn for `slot` of a canvas drawn every `tick`: one that
/// takes a whole number of the canvas's frames takes the same ones always, evenly apart.
pub(crate) fn takes(slot: i64, tick: Duration, period: Duration) -> Option<bool> {
    let every = period.as_secs_f64() / tick.as_secs_f64().max(1e-6);
    let whole = every.round();
    (whole >= 2.0 && (every - whole).abs() < 0.01).then(|| slot.rem_euclid(whole as i64) == 0)
}
