//! What has the keyboard when a key is typed: a text field (and where its caret is), or
//! something else, so the screen zoom's "Typing" zooms in only for typing into a field, not for
//! every key (a game's, a shortcut-less app's, a list's arrow keys).
//!
//! macOS asks Accessibility (the system-wide focused element, its role, its caret's bounds). That
//! goes to the app in front and may take a while, so it runs on a thread of its own: a key is
//! handed over with [`key_typed`] and the answer read later with [`last_in_field`]. Without the
//! Accessibility permission, and elsewhere than macOS, every key counts as typing (as before).
//!
//! Chromium and Electron apps build their accessibility tree only when asked: an app whose focus
//! can't be told is asked once (`AXManualAccessibility`), as assistive apps do.

use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::Instant;

/// What had the keyboard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Focus {
    /// Can't be told (no Accessibility permission, or not macOS): taken as typing.
    Unknown,
    /// Not a text field.
    Elsewhere,
    /// A text field; its caret's centre in display points, when the app says.
    Text { caret: Option<(f32, f32)> },
}

/// When a key was typed into a field, and its caret then (display points).
type Typed = (Instant, Option<(f32, f32)>);

/// The newest key typed into a field (or when that can't be told).
static LAST: Mutex<Option<Typed>> = Mutex::new(None);
static ASK: Mutex<Option<Sender<Instant>>> = Mutex::new(None);

/// A key was typed at `at`: what has the keyboard is looked up in the background.
pub fn key_typed(at: Instant) {
    let mut ask = ASK.lock().unwrap_or_else(|e| e.into_inner());
    let tx = ask.get_or_insert_with(|| {
        let (tx, rx) = channel::<Instant>();
        let _ = std::thread::Builder::new().name("text-focus".into()).spawn(move || {
            while let Ok(mut at) = rx.recv() {
                // only the newest of keys that came while the last was looked up
                while let Ok(newer) = rx.try_recv() {
                    at = newer;
                }
                let caret = match focused() {
                    Focus::Elsewhere => continue,
                    Focus::Unknown => None,
                    Focus::Text { caret } => caret,
                };
                *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((at, caret));
            }
        });
        tx
    });
    let _ = tx.send(at);
}

/// When a key was last typed into a text field, and its caret then (display points).
pub fn last_in_field() -> Option<Typed> {
    *LAST.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lightair may read what has the keyboard (Accessibility).
pub fn allowed() -> bool {
    mac::trusted()
}

/// Asks macOS for Accessibility (its prompt, once), else opens its pane.
pub fn ask() {
    mac::ask();
}

/// What has the keyboard now (blocks on the app in front; not on the UI thread).
pub fn focused() -> Focus {
    mac::focused()
}

#[cfg(target_os = "macos")]
mod mac {
    #![allow(non_upper_case_globals, non_snake_case)]

    use super::Focus;
    use std::collections::HashSet;
    use std::ffi::{CStr, CString, c_void};
    use std::sync::Mutex;

    type CFTypeRef = *const c_void;
    type AXUIElementRef = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    const kAXValueCGRectType: u32 = 3;
    const kAXValueCFRangeType: u32 = 4;
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringCreateWithCString(alloc: *const c_void, s: *const i8, encoding: u32) -> CFTypeRef;
        fn CFStringGetCString(s: CFTypeRef, buf: *mut i8, size: isize, encoding: u32) -> bool;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFDictionaryCreate(
            alloc: *const c_void,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            n: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFTypeRef;
        static kCFBooleanTrue: CFTypeRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
        fn AXUIElementCreateSystemWide() -> AXUIElementRef;
        fn AXUIElementSetMessagingTimeout(e: AXUIElementRef, seconds: f32) -> i32;
        fn AXUIElementCopyAttributeValue(e: AXUIElementRef, attr: CFTypeRef, value: *mut CFTypeRef) -> i32;
        fn AXUIElementCopyParameterizedAttributeValue(
            e: AXUIElementRef,
            attr: CFTypeRef,
            param: CFTypeRef,
            value: *mut CFTypeRef,
        ) -> i32;
        fn AXUIElementSetAttributeValue(e: AXUIElementRef, attr: CFTypeRef, value: CFTypeRef) -> i32;
        fn AXUIElementGetPid(e: AXUIElementRef, pid: *mut i32) -> i32;
        fn AXValueCreate(kind: u32, value: *const c_void) -> CFTypeRef;
        fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
        fn AXValueGetTypeID() -> usize;
        static kAXTrustedCheckOptionPrompt: CFTypeRef;
    }

    /// A CoreFoundation object this owns (released when dropped).
    struct Cf(CFTypeRef);
    impl Drop for Cf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cfstr(s: &str) -> Cf {
        let c = CString::new(s).unwrap_or_default();
        Cf(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }

    fn attr(e: AXUIElementRef, name: &str) -> Option<Cf> {
        let name = cfstr(name);
        let mut v: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyAttributeValue(e, name.0, &mut v) };
        (err == 0 && !v.is_null()).then_some(Cf(v))
    }

    fn text(e: AXUIElementRef, name: &str) -> Option<String> {
        let v = attr(e, name)?;
        if unsafe { CFGetTypeID(v.0) != CFStringGetTypeID() } {
            return None;
        }
        let mut buf = [0i8; 256];
        unsafe { CFStringGetCString(v.0, buf.as_mut_ptr(), buf.len() as isize, UTF8) }
            .then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
    }

    fn ax_value<T: Copy>(v: &Cf, kind: u32, mut out: T) -> Option<T> {
        if unsafe { CFGetTypeID(v.0) != AXValueGetTypeID() } {
            return None;
        }
        unsafe { AXValueGetValue(v.0, kind, &mut out as *mut T as *mut c_void) }.then_some(out)
    }

    /// The bounds of `range` in the element's text.
    fn bounds(e: AXUIElementRef, range: CFRange) -> Option<CGRect> {
        let param = Cf(unsafe { AXValueCreate(kAXValueCFRangeType, &range as *const CFRange as *const c_void) });
        if param.0.is_null() {
            return None;
        }
        let name = cfstr("AXBoundsForRange");
        let mut v: CFTypeRef = std::ptr::null();
        let err = unsafe { AXUIElementCopyParameterizedAttributeValue(e, name.0, param.0, &mut v) };
        if err != 0 || v.is_null() {
            return None;
        }
        let r = ax_value(&Cf(v), kAXValueCGRectType, CGRect::default())?;
        // apps without an answer give an empty rect at the origin
        let real = r.x.is_finite() && r.y.is_finite() && (r.x != 0.0 || r.y != 0.0) && r.h > 0.0;
        real.then_some(r)
    }

    /// The caret's centre: the selection's start (an empty selection is the caret), or just past
    /// the character before it.
    fn caret(e: AXUIElementRef) -> Option<(f32, f32)> {
        let sel = attr(e, "AXSelectedTextRange")?;
        let range = ax_value(&sel, kAXValueCFRangeType, CFRange { location: 0, length: 0 })?;
        let at = CFRange { location: range.location, length: 0 };
        if let Some(r) = bounds(e, at) {
            return Some(((r.x + r.w / 2.0) as f32, (r.y + r.h / 2.0) as f32));
        }
        if range.location > 0 {
            let before = CFRange { location: range.location - 1, length: 1 };
            if let Some(r) = bounds(e, before) {
                return Some(((r.x + r.w) as f32, (r.y + r.h / 2.0) as f32));
            }
        }
        None
    }

    /// Roles that take text; web pages' editable text shows as one of these too.
    const TEXT: &[&str] = &["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField", "AXSecureTextField"];
    /// Roles that say nothing about what has the keyboard: the app's tree may not be built yet.
    const VAGUE: &[&str] = &["AXWindow", "AXApplication", "AXGroup", "AXUnknown", ""];

    /// Apps asked to build their tree already (by process).
    static ASKED: Mutex<Option<HashSet<i32>>> = Mutex::new(None);

    pub fn trusted() -> bool {
        unsafe { AXIsProcessTrusted() }
    }

    pub fn ask() {
        let prompted = unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let d = Cf(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks as *const c_void,
                &kCFTypeDictionaryValueCallBacks as *const c_void,
            ));
            AXIsProcessTrustedWithOptions(d.0)
        };
        if !prompted {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
                .spawn();
        }
    }

    pub fn focused() -> Focus {
        if !trusted() {
            return Focus::Unknown;
        }
        let system = Cf(unsafe { AXUIElementCreateSystemWide() });
        if system.0.is_null() {
            return Focus::Unknown;
        }
        unsafe { AXUIElementSetMessagingTimeout(system.0, 0.25) };
        for attempt in 0..2 {
            let Some(element) = attr(system.0, "AXFocusedUIElement") else {
                // no element: the app in front may have no tree yet
                if attempt == 0 && build_tree(system.0) {
                    continue;
                }
                return Focus::Elsewhere;
            };
            let e = element.0;
            let role = text(e, "AXRole").unwrap_or_default();
            let subrole = text(e, "AXSubrole").unwrap_or_default();
            if TEXT.contains(&role.as_str()) || TEXT.contains(&subrole.as_str()) || editable_web(e) {
                return Focus::Text { caret: caret(e) };
            }
            if attempt == 0 && VAGUE.contains(&role.as_str()) && build_tree(system.0) {
                continue;
            }
            return Focus::Elsewhere;
        }
        Focus::Elsewhere
    }

    /// Editable web content that isn't a text role (a page's own editor): it says it's editable.
    fn editable_web(e: AXUIElementRef) -> bool {
        attr(e, "AXEditableAncestor").is_some()
    }

    /// Asks the app in front to build its accessibility tree (once per app): whether it was
    /// asked just now.
    fn build_tree(system: AXUIElementRef) -> bool {
        let Some(app) = attr(system, "AXFocusedApplication") else { return false };
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(app.0, &mut pid) } != 0 || pid == std::process::id() as i32 {
            return false;
        }
        let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        if !asked.get_or_insert_with(HashSet::new).insert(pid) {
            return false;
        }
        drop(asked);
        let name = cfstr("AXManualAccessibility");
        let ok = unsafe {
            AXUIElementSetMessagingTimeout(app.0, 0.25);
            AXUIElementSetAttributeValue(app.0, name.0, kCFBooleanTrue)
        } == 0;
        if ok {
            // the tree is built on the app's own thread: a moment for it
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
        ok
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    use super::Focus;

    pub fn trusted() -> bool {
        true
    }

    pub fn ask() {}

    pub fn focused() -> Focus {
        Focus::Unknown
    }
}
