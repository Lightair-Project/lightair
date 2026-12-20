//! What a running recording is watched for, once a second: the disk's time left (a notice under
//! 15 minutes, a clean stop before it fills), the disk falling behind the encoder, and "Record
//! while live" (a recording that starts and stops with the streams).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Window the bitrate is measured over.
const WINDOW: Duration = Duration::from_secs(10);
/// A recording is stopped cleanly with about this much still free (or a minute's worth of it).
const MARGIN_BYTES: u64 = 1 << 30;
/// Writing is caught up again once it has been steady this long.
const BEHIND_CLEAR: Duration = Duration::from_secs(10);
/// How long a recording started for a live stream may take to show as running.
const AUTO_GRACE: Duration = Duration::from_secs(5);

/// The recording's volume as the last tick saw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiskStatus {
    pub free_bytes: u64,
    /// Recording time left at the current bitrate (`None`: nothing is being written, or no rate yet).
    pub left: Option<Duration>,
    /// The recording's bitrate now, kbps.
    pub kbps: u32,
    /// What is being written, bytes a second.
    pub bytes_per_second: u64,
    /// The disk writes slower than the encoder produces.
    pub write_behind: bool,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    /// Tell the person: a warning.
    Notice(String),
    /// Take this notice down (the trouble has passed).
    ClearNotice(String),
    /// Stop the recording (it's saved whole) and tell the person why.
    Stop(String),
    /// Start a recording: a stream went live.
    StartForLive,
    /// Stop the recording started for the streams: the last one ended.
    StopForLive,
}

pub struct Inputs {
    pub now: Instant,
    pub recording: bool,
    pub paused: bool,
    /// Bytes written by every recording so far.
    pub bytes: u64,
    /// Free bytes on the recording's volume.
    pub free: Option<u64>,
    pub write_behind: bool,
    /// Some stream is live (sending) / some stream is running (starting, live or ending).
    pub live: bool,
    pub streaming: bool,
    /// Settings › Recording › Record while live.
    pub record_while_live: bool,
    /// Settings › Recording › Disk: warn under this many minutes; stop cleanly before it's full.
    pub warn_minutes: u32,
    pub stop_when_full: bool,
}

pub const BEHIND_TEXT: &str = "The disk can't keep up: frames may drop";

#[derive(Default)]
pub struct RecWatch {
    samples: VecDeque<(Instant, u64)>,
    warned: bool,
    warned_behind: bool,
    /// When writing caught up (the warning goes 10 s after).
    behind_ok_since: Option<Instant>,
    live_before: bool,
    /// The running recording was started for the streams.
    auto: bool,
    auto_until: Option<Instant>,
    pub status: Option<DiskStatus>,
}

impl RecWatch {
    pub fn tick(&mut self, i: &Inputs) -> Vec<Action> {
        let mut out = Vec::new();
        self.live_tick(i, &mut out);
        self.disk_tick(i, &mut out);
        out
    }

    fn live_tick(&mut self, i: &Inputs, out: &mut Vec<Action>) {
        if i.record_while_live && i.live && !self.live_before && !i.recording {
            self.auto = true;
            self.auto_until = Some(i.now + AUTO_GRACE);
            out.push(Action::StartForLive);
        }
        if !i.streaming && self.live_before && self.auto && i.recording {
            out.push(Action::StopForLive);
        }
        if !i.recording && self.auto && self.auto_until.is_none_or(|t| i.now >= t) {
            self.auto = false;
        }
        if !i.streaming {
            self.live_before = false;
        } else if i.live {
            self.live_before = true;
        }
    }

    fn disk_tick(&mut self, i: &Inputs, out: &mut Vec<Action>) {
        if !i.recording {
            self.samples.clear();
            self.status = None;
            self.warned = false;
            self.warned_behind = false;
            self.behind_ok_since = None;
            return;
        }
        self.samples.push_back((i.now, i.bytes));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|(t, _)| i.now - *t > WINDOW) {
            self.samples.pop_front();
        }
        let rate = match (self.samples.front(), self.samples.back()) {
            (Some((t0, b0)), Some((t1, b1))) if *t1 - *t0 >= Duration::from_secs(3) && !i.paused => {
                b1.saturating_sub(*b0) as f64 / (*t1 - *t0).as_secs_f64()
            }
            _ => 0.0,
        };
        let left = i.free.filter(|_| rate >= 1_000.0).map(|f| Duration::from_secs_f64(f as f64 / rate));
        self.status = i.free.map(|free_bytes| DiskStatus {
            free_bytes,
            left,
            kbps: (rate * 8.0 / 1000.0) as u32,
            bytes_per_second: rate as u64,
            write_behind: i.write_behind,
        });
        if let (Some(free), Some(left)) = (i.free, left) {
            let margin = MARGIN_BYTES.max(rate as u64 * 60);
            if i.stop_when_full && free <= margin {
                out.push(Action::Stop("Recording stopped, disk nearly full. File saved".into()));
                return;
            }
            let warn = Duration::from_secs(i.warn_minutes as u64 * 60);
            // the warning comes back if space is freed
            if left > warn + Duration::from_secs(300) {
                self.warned = false;
            }
            if left < warn && !self.warned {
                self.warned = true;
                out.push(Action::Notice(format!("About {} of recording left on this drive", format_left(left))));
            }
        }
        if i.write_behind {
            self.behind_ok_since = None;
            if !self.warned_behind {
                self.warned_behind = true;
                out.push(Action::Notice(BEHIND_TEXT.into()));
            }
        } else if self.warned_behind {
            let since = *self.behind_ok_since.get_or_insert(i.now);
            if i.now - since >= BEHIND_CLEAR {
                self.warned_behind = false;
                self.behind_ok_since = None;
                out.push(Action::ClearNotice(BEHIND_TEXT.into()));
            }
        }
    }
}

/// "2 h 14 min", "12 min", "1 min", "under a minute".
pub fn format_left(left: Duration) -> String {
    let m = left.as_secs() / 60;
    match m {
        0 => "under a minute".into(),
        1 => "1 min".into(),
        2..60 => format!("{m} min"),
        _ if m.is_multiple_of(60) => format!("{} h", m / 60),
        _ => format!("{} h {} min", m / 60, m % 60),
    }
}
