//! How often the window's own loops look: while Lightair is in sight or something runs (a stream, a
//! recording), as often as each asks; with neither (only the menu bar icon, the window hidden,
//! minimised or covered), once a second. Whatever must be answered at once all the same (a global
//! shortcut, a MIDI control, the window shown again) calls [`wake`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_channel::oneshot;
use gpui_kit::BackgroundExecutor;
use parking_lot::Mutex;

/// Nothing of Lightair is on screen and nothing runs.
static RESTING: AtomicBool = AtomicBool::new(false);
/// The loops waiting out a rest.
static WAITING: Mutex<Vec<oneshot::Sender<()>>> = Mutex::new(Vec::new());
/// How long a loop waits while Lightair rests.
const REST: Duration = Duration::from_secs(1);

/// Lightair rests, or doesn't any more (its loops go on at once then). The window says so.
pub fn set_resting(resting: bool) {
    lightair_host::audio_host::set_resting(resting);
    if RESTING.swap(resting, Ordering::Relaxed) && !resting {
        wake();
    }
}

/// Every loop waiting out a rest looks now. Any thread.
pub fn wake() {
    for w in std::mem::take(&mut *WAITING.lock()) {
        let _ = w.send(());
    }
}

/// The time until a loop that looks every `ms` milliseconds looks again.
pub async fn every(ms: u64, executor: &BackgroundExecutor) {
    let ms = Duration::from_millis(ms);
    if !RESTING.load(Ordering::Relaxed) {
        return executor.timer(ms).await;
    }
    let (tx, rx) = oneshot::channel();
    {
        let mut waiting = WAITING.lock();
        waiting.retain(|w| !w.is_canceled());
        waiting.push(tx);
    }
    // (woken meanwhile: seen here, as it was before this loop waited)
    if !RESTING.load(Ordering::Relaxed) {
        return;
    }
    let _ = futures_util::future::select(executor.timer(REST.max(ms)), rx).await;
}
