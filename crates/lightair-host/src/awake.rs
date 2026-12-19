//! Keeps the computer awake while Lightair is live or recording: the system may not sleep on
//! idle and the app isn't throttled (macOS: a power assertion and an App Nap opt-out; Windows:
//! `SetThreadExecutionState`). The display may still sleep. Held only while something is on
//! air, dropped the moment nothing is, and by the system itself if Lightair quits or crashes.

use std::time::Duration;

/// Starts the watcher: every couple of seconds it asks `on_air` and holds or drops the
/// keep-awake to match. Call once at start-up.
pub fn watch(on_air: impl Fn() -> bool + Send + 'static) {
    let spawned = std::thread::Builder::new().name("keep-awake".into()).spawn(move || {
        let mut held: Option<Hold> = None;
        loop {
            let want = on_air();
            if want && held.is_none() {
                held = Hold::take();
                if held.is_some() {
                    tracing::info!("keeping the computer awake while live or recording");
                }
            } else if !want && held.take().is_some() {
                tracing::info!("no longer keeping the computer awake");
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(%e, "keep-awake watcher");
    }
}

#[cfg(target_os = "macos")]
struct Hold {
    assertion: u32,
    activity: *mut objc2::runtime::AnyObject,
}

// SAFETY: the assertion id is a plain number and the activity token is only retained and
// released (both thread-safe); it is used from the watcher's one thread.
#[cfg(target_os = "macos")]
unsafe impl Send for Hold {}

#[cfg(target_os = "macos")]
impl Hold {
    fn take() -> Option<Self> {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        use objc2_core_foundation::CFString;
        use objc2_foundation::NSString;
        use std::ffi::c_void;

        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOPMAssertionCreateWithName(kind: *const c_void, level: u32, name: *const c_void, id: *mut u32) -> i32;
        }
        const ASSERTION_ON: u32 = 255;
        // NSActivityUserInitiated (0x00FFFFFF, with idle system sleep disabled) | NSActivityLatencyCritical
        const ACTIVITY: u64 = 0x00FF_FFFF | 0xFF_0000_0000;

        let kind = CFString::from_static_str("PreventUserIdleSystemSleep");
        let name = CFString::from_static_str("Lightair is live or recording");
        let mut assertion = 0u32;
        // SAFETY: valid CFStrings and a valid place for the id.
        let r = unsafe {
            IOPMAssertionCreateWithName(
                &*kind as *const CFString as *const c_void,
                ASSERTION_ON,
                &*name as *const CFString as *const c_void,
                &mut assertion,
            )
        };
        if r != 0 {
            tracing::warn!(code = r, "power assertion refused");
            assertion = 0;
        }
        let reason = NSString::from_str("Lightair is live or recording");
        // SAFETY: standard Foundation calls; the returned token is retained until released.
        let activity: *mut AnyObject = unsafe {
            let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
            let token: *mut AnyObject = msg_send![info, beginActivityWithOptions: ACTIVITY, reason: &*reason];
            msg_send![token, retain]
        };
        if assertion == 0 && activity.is_null() {
            return None;
        }
        Some(Self { assertion, activity })
    }
}

#[cfg(target_os = "macos")]
impl Drop for Hold {
    fn drop(&mut self) {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            fn IOPMAssertionRelease(id: u32) -> i32;
        }
        // SAFETY: the id and token are the ones taken in `take`, released once.
        unsafe {
            if self.assertion != 0 {
                IOPMAssertionRelease(self.assertion);
            }
            if !self.activity.is_null() {
                let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
                let _: () = msg_send![info, endActivity: self.activity];
                let _: () = msg_send![self.activity, release];
            }
        }
    }
}

#[cfg(windows)]
struct Hold;

#[cfg(windows)]
impl Hold {
    fn take() -> Option<Self> {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        // SAFETY: a plain flag call; it applies to the calling thread, which lives as long as
        // the watcher and is cleared when the hold is dropped.
        let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        (before != 0).then_some(Self)
    }
}

#[cfg(windows)]
impl Drop for Hold {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
        // SAFETY: as in `take`, on the same thread.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
struct Hold;

#[cfg(not(any(target_os = "macos", windows)))]
impl Hold {
    fn take() -> Option<Self> {
        None
    }
}
