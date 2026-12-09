//! Answers that are slow to get — from the system (devices, permissions, running apps), the disk,
//! the Keychain, the network — kept for the UI. GPUI draws a view again on every hover, keystroke,
//! caret blink and animation frame, so nothing slow may be asked while drawing: a draw reads the
//! last answer here at once. An answer older than its interval (or forgotten) is asked again on a
//! thread of its own, and the views that [`watch`] draw again only when an answer changed.
//!
//! The first time a key is asked, it's asked where it's asked (the screen needs an answer to show);
//! after that, never on the caller's thread.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui_kit::*;

struct Entry<V> {
    value: V,
    at: Instant,
    asking: bool,
    stale: bool,
    /// Times forgotten: an answer asked before the last forget is asked again.
    forgotten: u64,
}

/// Answers by key (a device's name by its id, an account by its platform).
pub struct SlowMap<K, V> {
    every: Duration,
    ask: fn(&K) -> V,
    map: Mutex<Option<HashMap<K, Entry<V>>>>,
}

impl<K, V> SlowMap<K, V>
where
    K: Hash + Eq + Clone + Send + 'static,
    V: Clone + PartialEq + Send + 'static,
{
    /// Answers `ask` gives, asked again when older than `every`.
    pub const fn new(every: Duration, ask: fn(&K) -> V) -> Self {
        Self { every, ask, map: Mutex::new(None) }
    }

    /// The last answer for `key` (asked here the first time only).
    pub fn get(&'static self, key: &K) -> V {
        {
            let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = m.get_or_insert_with(HashMap::new).get_mut(key) {
                if !e.asking && (e.stale || e.at.elapsed() >= self.every) {
                    e.asking = true;
                    let (k, asked) = (key.clone(), e.forgotten);
                    std::thread::spawn(move || self.answer(k, asked));
                }
                return e.value.clone();
            }
        }
        let value = (self.ask)(key);
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        m.get_or_insert_with(HashMap::new)
            .entry(key.clone())
            .or_insert(Entry { value: value.clone(), at: Instant::now(), asking: false, stale: false, forgotten: 0 });
        value
    }

    /// Asks again for every key on its next read (after a sign-in, a download, a device change),
    /// showing the old answer until the new one comes.
    pub fn forget(&self) {
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        for e in m.get_or_insert_with(HashMap::new).values_mut() {
            e.stale = true;
            e.forgotten += 1;
        }
    }

    fn answer(&'static self, key: K, asked: u64) {
        let value = (self.ask)(&key);
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = m.get_or_insert_with(HashMap::new).get_mut(&key) {
            if e.value != value {
                e.value = value;
                changed();
            }
            e.at = Instant::now();
            e.asking = false;
            // forgotten while it was asked: the answer may be from before, so it's asked again
            e.stale = e.forgotten != asked;
        }
        // (a stale answer is asked again on its next read, or now if anything watches)
        let again = m.as_ref().and_then(|m| m.get(&key)).is_some_and(|e| e.stale);
        drop(m);
        if again {
            changed();
        }
    }
}

/// One answer (a [`SlowMap`] with no key).
pub struct Slow<V>(SlowMap<(), V>);

impl<V: Clone + PartialEq + Send + 'static> Slow<V> {
    pub const fn new(every: Duration, ask: fn(&()) -> V) -> Self {
        Self(SlowMap::new(every, ask))
    }

    pub fn get(&'static self) -> V {
        self.0.get(&())
    }

    pub fn forget(&self) {
        self.0.forget()
    }
}

/// The views that show slow answers: notified (on the UI thread) when one changed.
pub struct Answers;

static WAKE: OnceLock<futures_channel::mpsc::UnboundedSender<()>> = OnceLock::new();
struct Global(Entity<Answers>);
impl gpui_kit::Global for Global {}

/// An answer changed: the watching views draw again (several changes at once draw once). Kept
/// answers of their own (`permissions`) call it too.
pub(crate) fn changed() {
    if let Some(w) = WAKE.get() {
        let _ = w.unbounded_send(());
    }
}

/// Set up once at launch.
pub fn init(cx: &mut App) {
    let answers = cx.new(|_| Answers);
    cx.set_global(Global(answers.clone()));
    let (tx, mut rx) = futures_channel::mpsc::unbounded::<()>();
    let _ = WAKE.set(tx);
    cx.spawn(async move |cx| {
        use futures_util::StreamExt;
        while rx.next().await.is_some() {
            while rx.try_recv().is_ok() {}
            answers.update(cx, |_, cx| cx.notify());
        }
    })
    .detach();
}

/// The view `cx` belongs to draws again when a slow answer changes.
pub fn watch<T: 'static>(cx: &mut Context<T>) {
    if let Some(Global(answers)) = cx.try_global::<Global>() {
        let answers = answers.clone();
        cx.observe(&answers, |_, _, cx| cx.notify()).detach();
    }
}

// ------------------------------------------------------------ answers several places use

/// This computer's address on the local network (a UDP socket is opened to find it).
pub static LOCAL_IP: Slow<Option<String>> =
    Slow::new(Duration::from_secs(5), |_| lightair_platform::net::local_ip());

/// What an audio device setting is called (None: the system default). Listing the system's
/// devices to find it takes milliseconds per device.
pub static DEVICE_NAME: SlowMap<String, Option<String>> =
    SlowMap::new(Duration::from_secs(5), |d| lightair_host::devices::device_name(d));

/// The signed-in account's name on a sign-in provider (a Keychain read). Forgotten when a sign-in
/// changes (`sign_in`).
pub static ACCOUNT_NAME: SlowMap<String, Option<String>> = SlowMap::new(Duration::from_secs(60), |p| {
    lightair_live::oauth::available(p).then(|| lightair_live::oauth::account(p)).flatten().map(|(_, name)| name)
});
