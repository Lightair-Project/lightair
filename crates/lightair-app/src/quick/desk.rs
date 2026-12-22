//! The desktop as Quick Record sees it: the displays, the windows on them, and where the pointer
//! is. Places are in the desktop's own units (points on macOS, pixels on Windows), the main
//! display's corner at 0,0.
//!
//! A check's desktop is made up ([`Desk::made`]): nothing of the person's is looked at then.

use lightair_platform::overlay::{self, Frame, WindowFinder};

/// A display.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub id: String,
    pub name: String,
    pub frame: Frame,
    /// Without the menu bar and the Dock, or the taskbar.
    pub work: Frame,
    /// A picture's pixels to one of the desktop's units.
    pub pixels: f64,
    /// The desktop's units to one of the interface's points.
    pub unit: f64,
}

impl Screen {
    /// Its size in pixels: what a recording of it measures.
    pub fn size_text(&self) -> String {
        size_text((self.frame.w * self.pixels, self.frame.h * self.pixels))
    }
}

/// `3024 × 1964`.
pub fn size_text((w, h): (f64, f64)) -> String {
    format!("{} × {}", w.round() as i64, h.round() as i64)
}

/// A window of another app.
#[derive(Debug, Clone, PartialEq)]
pub struct Win {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub pid: i32,
    pub frame: Frame,
    /// On another Space, hidden or minimised.
    pub hidden: bool,
}

impl Win {
    /// Its app, and its title where that says more.
    pub fn names(&self) -> (String, Option<String>) {
        let title = self.title.trim();
        if self.app.is_empty() {
            return (if title.is_empty() { "Window".into() } else { title.into() }, None);
        }
        let more = !title.is_empty() && title != self.app;
        (self.app.clone(), more.then(|| title.to_string()))
    }
}

/// A made-up desktop.
#[derive(Debug, Clone, Default)]
pub struct Made {
    pub screens: Vec<Screen>,
    /// Front to back.
    pub windows: Vec<Win>,
    pub pointer: (f64, f64),
}

pub struct Desk {
    /// The main one first.
    pub screens: Vec<Screen>,
    finder: WindowFinder,
    pub made: Option<Made>,
}

impl Desk {
    pub fn new() -> Desk {
        Desk { screens: Vec::new(), finder: WindowFinder::new(), made: None }
    }

    /// Looks at the displays again; whether anything about them changed.
    pub fn look(&mut self) -> bool {
        let now = match &self.made {
            Some(m) => m.screens.clone(),
            None => real_screens(),
        };
        // (none at all for a moment, as displays sleep or are swapped: the last ones stay)
        if now.is_empty() || now == self.screens {
            return false;
        }
        self.screens = now;
        true
    }

    /// The display a point is on (the main one when it's on none).
    pub fn at(&self, (x, y): (f64, f64)) -> usize {
        self.screens.iter().position(|s| s.frame.contains(x, y)).unwrap_or(0)
    }

    pub fn named(&self, id: &str) -> Option<usize> {
        self.screens.iter().position(|s| s.id == id)
    }

    pub fn pointer(&self) -> (f64, f64) {
        match &self.made {
            Some(m) => m.pointer,
            None => {
                let (x, y) = lightair_platform::input::pointer();
                (x as f64, y as f64)
            }
        }
    }

    /// The window under a point: cheap enough for every move of the pointer.
    pub fn window_at(&mut self, (x, y): (f64, f64)) -> Option<Win> {
        match &self.made {
            Some(m) => m.windows.iter().find(|w| !w.hidden && w.frame.contains(x, y)).cloned(),
            None => self.finder.at(x, y).map(|w| Win {
                id: w.id,
                app: w.app,
                title: w.title,
                pid: w.pid,
                frame: w.frame,
                hidden: false,
            }),
        }
    }

    /// Where a window is now, `None` once it's closed or not on screen.
    pub fn place_of(&self, id: u32) -> Option<Frame> {
        match &self.made {
            Some(m) => m.windows.iter().find(|w| w.id == id && !w.hidden).map(|w| w.frame),
            None => {
                let r = lightair_capture::screen::place(&lightair_capture::screen::Target::Window(id))?;
                Some(Frame::new(r.x, r.y, r.width, r.height))
            }
        }
    }

    /// What lists the windows, front to back and then the hidden ones: slow, for a thread.
    pub fn lister(&self) -> Box<dyn FnOnce() -> Vec<Win> + Send> {
        match &self.made {
            Some(m) => {
                let windows = m.windows.clone();
                Box::new(move || windows)
            }
            None => Box::new(windows::list),
        }
    }
}

fn real_screens() -> Vec<Screen> {
    let known = lightair_capture::screen::displays();
    overlay::displays()
        .into_iter()
        .enumerate()
        .map(|(k, d)| {
            let more = known.iter().find(|m| m.uuid == d.id);
            let name = more.map(|m| m.name.clone()).filter(|n| !n.is_empty());
            Screen {
                name: name.unwrap_or_else(|| if d.main { "Main display".into() } else { format!("Display {}", k + 1) }),
                pixels: if cfg!(windows) {
                    1.0
                } else {
                    more.map_or(d.scale, |m| m.pixel_size.0 as f64 / d.frame.w.max(1.0))
                },
                unit: if cfg!(windows) { d.scale } else { 1.0 },
                id: d.id,
                frame: d.frame,
                work: d.work,
            }
        })
        .collect()
}

/// Brings a window's app to the front (a hidden window was chosen: it has to be seen to be
/// recorded as it's used).
pub fn bring_forward(win: &Win) {
    #[cfg(target_os = "macos")]
    unsafe {
        use objc2::msg_send;
        use objc2::runtime::{AnyClass, AnyObject};
        let Some(class) = AnyClass::get(c"NSRunningApplication") else { return };
        let app: *mut AnyObject = msg_send![class, runningApplicationWithProcessIdentifier: win.pid];
        if !app.is_null() {
            let _: bool = msg_send![app, unhide];
            // (NSApplicationActivateAllWindows)
            let _: bool = msg_send![app, activateWithOptions: 1usize];
        }
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};
        let window = win.id as usize as *mut core::ffi::c_void;
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = win;
}

/// The windows of ordinary apps, hidden ones too, from the window server's list.
#[cfg(target_os = "macos")]
mod windows {
    use std::collections::HashMap;
    use std::ffi::c_void;

    use lightair_platform::overlay::Frame;
    use objc2::msg_send;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    use super::Win;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// The name of an ordinary app (one in the Dock), by its process.
    fn app_named(pid: i32) -> Option<String> {
        let class = AnyClass::get(c"NSRunningApplication")?;
        unsafe {
            let app: *mut AnyObject = msg_send![class, runningApplicationWithProcessIdentifier: pid];
            if app.is_null() {
                return None;
            }
            let policy: isize = msg_send![app, activationPolicy];
            if policy != 0 {
                return None;
            }
            let name: Option<Retained<NSString>> = msg_send![app, localizedName];
            Some(name.map(|n| n.to_string()).unwrap_or_default())
        }
    }

    pub fn list() -> Vec<Win> {
        let own = std::process::id() as i32;
        let mut apps: HashMap<i32, Option<String>> = HashMap::new();
        let (mut shown, mut hidden) = (Vec::new(), Vec::new());
        autoreleasepool(|_| unsafe {
            // every window (0) without the desktop's own (16)
            let list = CGWindowListCopyWindowInfo(1 << 4, 0);
            if list.is_null() {
                return;
            }
            let array = list as *mut AnyObject;
            let count: usize = msg_send![array, count];
            let value = |info: *mut AnyObject, key: &str| -> *mut AnyObject {
                let key = NSString::from_str(key);
                msg_send![info, objectForKey: &*key]
            };
            let number =
                |v: *mut AnyObject| -> Option<f64> { if v.is_null() { None } else { Some(msg_send![v, doubleValue]) } };
            for i in 0..count {
                let info: *mut AnyObject = msg_send![array, objectAtIndex: i];
                if number(value(info, "kCGWindowLayer")) != Some(0.0)
                    || number(value(info, "kCGWindowAlpha")).is_some_and(|a| a <= 0.0)
                {
                    continue;
                }
                let Some(pid) = number(value(info, "kCGWindowOwnerPID")).map(|p| p as i32).filter(|p| *p != own) else {
                    continue;
                };
                let Some(id) = number(value(info, "kCGWindowNumber")) else { continue };
                let bounds = value(info, "kCGWindowBounds");
                if bounds.is_null() {
                    continue;
                }
                let side = |key: &str| number(value(bounds, key)).unwrap_or(0.0);
                let frame = Frame::new(side("X"), side("Y"), side("Width"), side("Height"));
                let on = number(value(info, "kCGWindowIsOnscreen")).is_some_and(|v| v != 0.0);
                let title = value(info, "kCGWindowName");
                let title = if title.is_null() { String::new() } else { (*title.cast::<NSString>()).to_string() };
                // (apps keep windows nobody has ever seen: those have no title, or are tiny)
                let least = if on { 40.0 } else { 160.0 };
                if frame.w < least || frame.h < least || (!on && title.is_empty()) {
                    continue;
                }
                let Some(app) = apps.entry(pid).or_insert_with(|| app_named(pid)).clone() else { continue };
                let win = Win { id: id as u32, app, title, pid, frame, hidden: !on };
                if on { shown.push(win) } else { hidden.push(win) }
            }
            CFRelease(list);
        });
        shown.append(&mut hidden);
        shown
    }
}

#[cfg(not(target_os = "macos"))]
mod windows {
    use lightair_platform::overlay::Frame;

    use super::Win;

    pub fn list() -> Vec<Win> {
        let own = std::process::id() as i32;
        let mut all: Vec<Win> = lightair_capture::screen::shareable()
            .map(|s| s.windows)
            .unwrap_or_default()
            .into_iter()
            .filter(|w| w.layer == 0 && w.pid != Some(own) && w.size.0 >= 40 && w.size.1 >= 40)
            .map(|w| Win {
                id: w.id,
                app: w.app_name.unwrap_or_default(),
                title: w.title,
                pid: w.pid.unwrap_or(0),
                frame: Frame::new(0.0, 0.0, w.size.0 as f64, w.size.1 as f64),
                hidden: !w.on_screen,
            })
            .collect();
        all.sort_by_key(|w| w.hidden);
        all
    }
}
