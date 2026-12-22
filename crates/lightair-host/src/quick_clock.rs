//! A quick recording's clock: when it began, was paused and ended, on the host clock
//! (`crate::clock::now_ns`). Every part of it (pictures, sound, input) places what it has by when
//! that was captured, so all its files run together, their pauses left out, however late each part
//! gets to its work.

use parking_lot::Mutex;

/// A moment on the recording's own clock (its files').
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// Before it began.
    Before,
    /// This far into the files (ns).
    In(i64),
    /// During a pause, which is this far into the files.
    Paused(i64),
    /// After it ended.
    After,
}

#[derive(Debug, Default, Clone)]
struct Marks {
    start: Option<i64>,
    /// From and to; `to` open while it's paused.
    pauses: Vec<(i64, Option<i64>)>,
    end: Option<i64>,
}

impl Marks {
    /// The time paused before `ns`.
    fn paused_before(&self, ns: i64) -> i64 {
        self.pauses.iter().map(|&(a, b)| (b.unwrap_or(ns).min(ns) - a).max(0)).sum()
    }

    fn length(&self, now: i64) -> i64 {
        let Some(start) = self.start else { return 0 };
        let to = self.end.unwrap_or(now).max(start);
        to - start - self.paused_before(to)
    }
}

/// Shared by a recording's parts.
#[derive(Debug, Default)]
pub struct FileClock(Mutex<Marks>);

impl FileClock {
    /// It begins at `ns`. False when it had already.
    pub fn start(&self, ns: i64) -> bool {
        let mut m = self.0.lock();
        let first = m.start.is_none() && m.end.is_none();
        if first {
            m.start = Some(ns);
        }
        first
    }

    /// Paused from `ns`. False when it isn't running.
    pub fn pause(&self, ns: i64) -> bool {
        let mut m = self.0.lock();
        let runs = m.start.is_some() && m.end.is_none() && m.pauses.last().is_none_or(|p| p.1.is_some());
        if runs {
            m.pauses.push((ns, None));
        }
        runs
    }

    /// Goes on from `ns`. False when it isn't paused.
    pub fn resume(&self, ns: i64) -> bool {
        let mut m = self.0.lock();
        if m.end.is_some() {
            return false;
        }
        match m.pauses.last_mut() {
            Some(p) if p.1.is_none() => {
                p.1 = Some(ns.max(p.0));
                true
            }
            _ => false,
        }
    }

    /// It ends at `ns` (where it was paused, when it is). False when it had already.
    pub fn end(&self, ns: i64) -> bool {
        let mut m = self.0.lock();
        if m.end.is_some() {
            return false;
        }
        let paused = m.pauses.last().filter(|p| p.1.is_none()).map(|p| p.0);
        if let Some(from) = paused {
            m.pauses.pop();
            m.end = Some(from);
        } else {
            m.end = Some(ns);
        }
        true
    }

    pub fn started(&self) -> Option<i64> {
        self.0.lock().start
    }

    pub fn ended(&self) -> Option<i64> {
        self.0.lock().end
    }

    pub fn paused(&self) -> bool {
        self.0.lock().pauses.last().is_some_and(|p| p.1.is_none())
    }

    /// Where the host time `ns` is in the files.
    pub fn at(&self, ns: i64) -> At {
        let m = self.0.lock();
        match (m.start, m.end) {
            (None, _) => return At::Before,
            (Some(s), _) if ns < s => return At::Before,
            (_, Some(e)) if ns >= e => return At::After,
            _ => {}
        }
        let t = ns - m.start.unwrap_or(ns) - m.paused_before(ns);
        if m.pauses.iter().any(|&(a, b)| ns >= a && b.is_none_or(|b| ns < b)) { At::Paused(t) } else { At::In(t) }
    }

    /// How much is recorded (ns): up to `now`, or all of it once it has ended.
    pub fn length(&self, now: i64) -> i64 {
        self.0.lock().length(now)
    }

    /// The parts of the host times `from..to` that are recorded.
    pub fn recorded(&self, from: i64, to: i64) -> Vec<(i64, i64)> {
        let m = self.0.lock();
        let Some(start) = m.start else { return Vec::new() };
        let (mut a, b) = (from.max(start), to.min(m.end.unwrap_or(to)));
        let mut out = Vec::new();
        for &(p, q) in &m.pauses {
            if a >= b || p >= b {
                break;
            }
            if p > a {
                out.push((a, p));
            }
            a = a.max(q.unwrap_or(i64::MAX));
        }
        if a < b {
            out.push((a, b));
        }
        out
    }

    /// Its pauses: where in the files each is, and how long it was (ms).
    pub fn pauses_ms(&self) -> Vec<(u64, u64)> {
        let m = self.0.lock();
        let start = m.start.unwrap_or(0);
        m.pauses
            .iter()
            .map(|&(a, b)| {
                let at = a - start - m.paused_before(a);
                ((at.max(0) / 1_000_000) as u64, (b.map_or(0, |b| b - a) / 1_000_000) as u64)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
