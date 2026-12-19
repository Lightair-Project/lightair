//! The moments log a recording keeps beside it (docs/plans/highlights.md): each second, the
//! chat's activity and the program's level; at the end, the markers set while it ran. The
//! Editor's Highlights panel finds the moments worth keeping in it
//! (`lightair_render::moments`).
//!
//! The level comes from a tap on the mixer's Program (what the recording records): the tap's
//! thread adds up the squared samples, the Studio's 1 Hz tick takes the sum. Chat is counted from
//! the chat hub's new events at the same tick.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lightair_live::Kind as ChatKind;
use lightair_render::moments::{self, Log, Mark};

/// Saved this often while it runs (a crash still leaves most of it).
const SAVE_EVERY: Duration = Duration::from_secs(30);

pub struct MomentsRecorder {
    log: Log,
    /// Where it's saved while the recording runs (beside its first file).
    path: Option<PathBuf>,
    /// The squared samples and how many, since the last tick.
    level: Arc<parking_lot::Mutex<(f64, u64)>>,
    _tap: lightair_host::audio_host::MixTap,
    /// The last chat event counted.
    chat_from: u64,
    saved: Instant,
}

impl MomentsRecorder {
    /// Starts noting (the recording's first file, where it's saved while it runs).
    pub fn start(first_file: Option<&Path>, hub: &lightair_live::Hub) -> MomentsRecorder {
        let level = Arc::new(parking_lot::Mutex::new((0.0f64, 0u64)));
        let sum = level.clone();
        let tap = lightair_host::audio_host::tap_mix(0, move |interleaved, _| {
            let squares: f64 = interleaved.iter().map(|s| (*s as f64) * (*s as f64)).sum();
            let mut l = sum.lock();
            l.0 += squares;
            l.1 += interleaved.len() as u64;
        });
        MomentsRecorder {
            log: Log::new(chrono::Utc::now().timestamp_millis()),
            path: first_file.map(moments::log_path),
            level,
            _tap: tap,
            chat_from: hub.history().last().map_or(0, |e| e.id),
            saved: Instant::now(),
        }
    }

    /// The Studio's tick: what came since the last, noted at `recorded` (the recording's time so
    /// far; `None` while it's paused, when it's dropped).
    pub fn tick(&mut self, recorded: Option<Duration>, hub: &lightair_live::Hub) {
        let new = hub.since(self.chat_from);
        if let Some(last) = new.last() {
            self.chat_from = last.id;
        }
        let chat: u32 = new
            .iter()
            .filter(|e| !e.test && !e.deleted)
            .map(|e| match e.kind {
                ChatKind::Message => 1,
                ChatKind::Membership => 2,
                ChatKind::Paid | ChatKind::Raid { .. } => 3,
                _ => 0,
            })
            .sum();
        if !self.log.chat_read && !hub.status().is_empty() {
            self.log.chat_read = true;
        }
        let (squares, n) = std::mem::take(&mut *self.level.lock());
        let Some(recorded) = recorded else { return };
        // what was gathered over the last second: noted at its middle
        let second = (recorded.as_millis() as u64).saturating_sub(500) / 1000;
        let level = (n > 0).then(|| moments::db_of(squares / n as f64));
        self.log.note(second as usize, chat.min(u16::MAX as u32) as u16, level);
        if self.saved.elapsed() >= SAVE_EVERY {
            self.saved = Instant::now();
            if let Some(p) = &self.path
                && let Err(e) = self.log.save(p)
            {
                tracing::debug!(%e, "couldn't save the moments log");
            }
        }
    }

    /// The recording ended: its markers added, the log written beside each of its pictures'
    /// files. Where it was written.
    pub fn finish(mut self, markers: &[lightair_store::recordings::Marker], files: &[PathBuf]) -> Vec<PathBuf> {
        self.log.markers = markers.iter().map(|m| Mark { at_ms: m.at_ms, label: m.label.clone() }).collect();
        let mut written = Vec::new();
        for f in files {
            let path = moments::log_path(f);
            match self.log.save(&path) {
                Ok(()) => written.push(path),
                Err(e) => tracing::warn!(%e, "couldn't write the moments log"),
            }
        }
        // the one saved while it ran, beside a file that never came
        if let Some(p) = &self.path
            && !written.contains(p)
        {
            let _ = std::fs::remove_file(p);
        }
        written
    }
}

/// Whether a recording's file holds pictures (the log goes beside those).
pub fn is_video(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["mp4", "mov", "mkv", "m4v"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}
