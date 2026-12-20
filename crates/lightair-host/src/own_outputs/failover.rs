//! A destination with a backup stream: two RTMP connections, the main one carrying the stream
//! and the backup one kept open beside it, idle, with the same configuration. When the main one
//! has been down for the destination's "Switch after", the packets go to the backup one instead
//! (the same encode, so nothing is encoded twice), from the next keyframe; once the main one has
//! been healthy for [`GO_BACK_AFTER`] they go back (when the destination goes back), and the
//! backup is kept ready again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use lightair_feed::RtmpSender;
use parking_lot::Mutex;

use crate::outputs::BackupState;

/// How long the main stream must have been healthy before the stream goes back to it.
const GO_BACK_AFTER: Duration = Duration::from_secs(30);
/// How often the main stream is tried again while the backup carries the stream.
pub(super) const RETRY_MAIN: Duration = Duration::from_secs(5);

pub(super) struct Failover {
    pub main: RtmpSender,
    pub backup: RtmpSender,
    after: Duration,
    go_back: bool,
    on_backup: AtomicBool,
    /// The sender just switched to takes no picture before a keyframe.
    need_key: AtomicBool,
    /// The encoder is asked for a keyframe (the switch happened).
    want_key: AtomicBool,
    state: Mutex<Track>,
}

#[derive(Default)]
struct Track {
    main_down_since: Option<Instant>,
    main_up_since: Option<Instant>,
    switched: Option<(Instant, SystemTime, u32)>,
}

impl Failover {
    pub fn new(main: RtmpSender, backup: RtmpSender, after: Duration, go_back: bool) -> Failover {
        main.set_retry_wait(RETRY_MAIN.min(Duration::from_secs(5)));
        backup.set_retry_wait(RETRY_MAIN);
        Failover {
            main,
            backup,
            after,
            go_back,
            on_backup: AtomicBool::new(false),
            need_key: AtomicBool::new(false),
            want_key: AtomicBool::new(false),
            state: Mutex::new(Track::default()),
        }
    }

    pub fn both(&self) -> [&RtmpSender; 2] {
        [&self.main, &self.backup]
    }

    /// The sender carrying the stream now.
    pub fn active(&self) -> &RtmpSender {
        if self.on_backup.load(Ordering::Acquire) { &self.backup } else { &self.main }
    }

    /// Whether a picture goes to the active sender: not before a keyframe after a switch.
    pub fn takes_picture(&self, keyframe: bool) -> bool {
        if !self.need_key.load(Ordering::Acquire) {
            return true;
        }
        if keyframe {
            self.need_key.store(false, Ordering::Release);
        }
        keyframe
    }

    pub fn take_keyframe_request(&self) -> bool {
        self.active().take_keyframe_request() | self.want_key.swap(false, Ordering::AcqRel)
    }

    /// The main stream is down, the backup is up and the switch is yet to come: the stream isn't
    /// lost, so the destination mustn't give up.
    pub fn holding(&self) -> bool {
        !self.on_backup.load(Ordering::Acquire) && self.backup.stats().connected
    }

    /// Looks at both connections and switches when it's time. Returns what the row shows.
    pub fn tick(&self) -> BackupState {
        let (m, b) = (self.main.stats().connected, self.backup.stats().connected);
        let now = Instant::now();
        let mut t = self.state.lock();
        if m {
            t.main_down_since = None;
            t.main_up_since.get_or_insert(now);
        } else {
            t.main_up_since = None;
            t.main_down_since.get_or_insert(now);
        }
        let on = self.on_backup.load(Ordering::Acquire);
        if !on {
            if let Some(down) = t.main_down_since
                && now.duration_since(down) >= self.after
                && b
            {
                let secs = now.duration_since(down).as_secs() as u32;
                t.switched = Some((now, SystemTime::now(), secs));
                drop(t);
                self.switch(true);
                tracing::warn!(secs, "own outputs: the main stream is down, on the backup");
                return self.report();
            }
        } else {
            // back to the main one once it has been healthy long enough (or at once when the
            // backup itself stops and the main one is up)
            let healthy = t.main_up_since.is_some_and(|up| now.duration_since(up) >= GO_BACK_AFTER);
            if (self.go_back && healthy) || (!b && m) {
                t.switched = None;
                drop(t);
                self.switch(false);
                tracing::info!("own outputs: back on the main stream");
                return self.report();
            }
        }
        drop(t);
        self.report()
    }

    fn report(&self) -> BackupState {
        let t = self.state.lock();
        if self.on_backup.load(Ordering::Acquire) {
            let (since, at, down_s) = t.switched.unwrap_or((Instant::now(), SystemTime::now(), 0));
            return BackupState::OnBackup { since, at, down_s };
        }
        drop(t);
        if self.backup.stats().connected { BackupState::Ready } else { BackupState::BackupFailed }
    }

    /// "Back to main" (the row's button): now, if the main stream is up.
    pub fn back_to_main(&self) -> bool {
        if self.on_backup.load(Ordering::Acquire) && self.main.stats().connected {
            self.state.lock().switched = None;
            self.switch(false);
            return true;
        }
        false
    }

    fn switch(&self, to_backup: bool) {
        self.need_key.store(true, Ordering::Release);
        self.want_key.store(true, Ordering::Release);
        self.on_backup.store(to_backup, Ordering::Release);
    }
}
