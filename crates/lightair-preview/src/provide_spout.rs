//! Spout inputs (`syphon-input`, the kind Syphon's sources have too) received for the compositor
//! on Windows.
//!
//! - **One receiver per source while shown**, looked after by a thread of this module's own
//!   (opening a sender's texture talks to another process): a second after no compositor shows
//!   the source it's let go. A sender that isn't there yet, or went away, is looked for again
//!   every second; its last picture stays.
//! - **Pictures.** `lightair_host::shared_video::SpoutReceiver` opens the sender's shared
//!   Direct3D 11 texture and reads it back as BGRA with colours multiplied by alpha (or alpha 1
//!   when the source doesn't allow transparency); each picture is uploaded into a Lightair
//!   buffer the compositor isn't holding.
//! - **What isn't received:** a source with its crop on, and senders whose texture isn't 8-bit
//!   BGRA or RGBA (16-bit and float senders).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lightair_host::buffers::Copier;
use lightair_host::shared_video::SpoutReceiver;
use lightair_model::{Id, Source};
use parking_lot::Mutex;

use crate::provide_ndi::Latest;
use crate::providers::{Frame, Provider};

/// The source kind (the one Syphon's sources have).
const KIND: &str = "syphon-input";
/// How long a receiver keeps running once no compositor shows its source.
const LINGER: Duration = Duration::from_secs(1);
/// How often the receivers are read (about 60 a second at most).
const PERIOD: Duration = Duration::from_millis(8);
/// A sender that wasn't found, or went away, is looked for again after this.
const RETRY: Duration = Duration::from_secs(1);

/// Which sender a source shows, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    name: String,
    /// Alpha set to 1 (the source doesn't allow transparency).
    opaque: bool,
}

impl Wanted {
    fn of(source: &Source) -> Wanted {
        let s = |k: &str| source.settings.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let flag = |k: &str| source.settings.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
        let name = if s("name").is_empty() { s("uuid") } else { s("name") };
        Wanted { name, opaque: !flag("allow_transparency") }
    }
}

/// Receives the Spout inputs the compositors show.
#[derive(Default)]
pub(crate) struct Spout {
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// What each canvas's compositor shows.
    wanted: HashMap<Id, HashMap<Id, Wanted>>,
    entries: HashMap<Id, Entry>,
    /// The thread looking after the receivers is running.
    looking_after: bool,
}

struct Entry {
    wanted: Wanted,
    /// When the receiver stops unless a compositor shows its source again (`None`: shown).
    stop_at: Option<Instant>,
    /// When to look for the sender again while there's no receiver.
    next_try: Instant,
    receiver: Option<SpoutReceiver>,
    latest: Arc<Mutex<Option<Latest>>>,
    copier: Copier,
    scratch: Vec<u8>,
    serial: u64,
}

impl Provider for Spout {
    fn handles(&self, source: &Source) -> bool {
        source.kind == KIND
            && !source.settings.get("crop").and_then(|v| v.as_bool()).unwrap_or(false)
            && !Wanted::of(source).name.is_empty()
    }

    fn want(&self, canvas: Id, shown: &[&Source]) {
        let mut st = self.state.lock();
        if shown.is_empty() {
            st.wanted.remove(&canvas);
        } else {
            st.wanted.insert(canvas, shown.iter().map(|s| (s.id, Wanted::of(s))).collect());
        }
        if !st.looking_after && !st.wanted.is_empty() {
            let state = self.state.clone();
            let spawned =
                std::thread::Builder::new().name("lightair-spout-provider".into()).spawn(move || look_after(state));
            st.looking_after = spawned.is_ok();
        }
    }

    fn frame(&self, source: Id) -> Option<Frame> {
        let latest = self.state.lock().entries.get(&source)?.latest.clone();
        latest.lock().as_ref().map(Latest::frame)
    }
}

/// The thread that opens, reads and lets go of the receivers, until none is wanted or running.
fn look_after(state: Arc<Mutex<State>>) {
    loop {
        let now = Instant::now();
        let mut st = state.lock();
        let all: HashMap<Id, Wanted> =
            st.wanted.values().flat_map(|m| m.iter().map(|(id, w)| (*id, w.clone()))).collect();
        st.entries.retain(|id, entry| match all.get(id) {
            Some(w) if *w == entry.wanted => {
                entry.stop_at = None;
                true
            }
            // another sender or alpha now: made again below
            Some(_) => false,
            None => now < *entry.stop_at.get_or_insert(now + LINGER),
        });
        for (id, wanted) in all {
            let entry = st.entries.entry(id).or_insert_with(|| Entry {
                wanted,
                stop_at: None,
                next_try: now,
                receiver: None,
                latest: Arc::new(Mutex::new(None)),
                copier: Copier::default(),
                scratch: Vec::new(),
                serial: 0,
            });
            if entry.receiver.is_none() && now >= entry.next_try {
                entry.next_try = now + RETRY;
                entry.receiver = SpoutReceiver::open(&entry.wanted.name);
            }
            let Some(receiver) = entry.receiver.as_mut() else { continue };
            match receiver.read(&mut entry.scratch, entry.wanted.opaque) {
                Some(size) => {
                    if let Some(buffer) = entry.copier.from_memory(&entry.scratch, size.0 as usize * 4, size) {
                        entry.serial += 1;
                        *entry.latest.lock() = Some(Latest { buffer, serial: entry.serial });
                    }
                }
                // the sender went away (its last picture stays): look for it again in a moment
                None if !receiver.alive() => {
                    entry.receiver = None;
                    entry.next_try = now + RETRY;
                }
                None => {}
            }
        }
        // nothing to look after: this thread ends (`want` starts another when needed)
        if st.entries.is_empty() && st.wanted.is_empty() {
            st.looking_after = false;
            return;
        }
        drop(st);
        std::thread::sleep(PERIOD);
    }
}
