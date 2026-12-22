//! The icon in the menu bar (by the clock on Windows): what it shows, its menu, and what's done
//! with it.

use futures_channel::mpsc::unbounded;
use futures_util::StreamExt;
use gpui_kit::*;
use lightair_platform::status_item::{Event, Item, Look, Row, State};

use super::{Phase, Quick, home, surfaces};

const START: u32 = 1;
const LAST: u32 = 2;
const ICONS: u32 = 3;
const LIBRARY: u32 = 4;
const OPEN: u32 = 5;
const QUIT: u32 = 6;
pub const STOP: u32 = 7;
pub const PAUSE: u32 = 8;
pub const RESTART: u32 = 9;
pub const DISCARD: u32 = 10;

/// Puts the icon there.
pub fn put(quick: &Entity<Quick>, cx: &mut App) {
    // (its events come from the system's own, outside any update: they're passed on)
    let (tx, mut rx) = unbounded::<Event>();
    surfaces::show_icon(move |e| {
        let _ = tx.unbounded_send(e);
    });
    let quick = quick.downgrade();
    cx.spawn(async move |cx| {
        while let Some(e) = rx.next().await {
            let done = quick.update(cx, |q, cx| match e {
                Event::Click { .. } => q.click(cx),
                Event::Picked(id) => q.picked(id, cx),
                Event::RightClick { .. } => {}
            });
            if done.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// The shortcut as it's shown beside what it does; empty when it has none.
pub fn shortcut() -> String {
    crate::shortcuts::keys_of(crate::shortcuts::GlobalAction::QuickRecord)
        .map(|k| crate::shortcuts::display(&k))
        .unwrap_or_default()
}

impl Quick {
    /// The icon as it should look now, with its menu and tip.
    pub(super) fn show_icon(&self, _: &mut Context<Self>) {
        let look = self.icon_look();
        surfaces::set_look(look);
        surfaces::set_rows(self.icon_rows());
        surfaces::set_tip(match look.state {
            State::Ready => "Record the screen".into(),
            State::Countdown(_) => "Cancel".into(),
            State::Recording(_) | State::Paused(_) => "Stop recording".into(),
        });
    }

    pub fn icon_look(&self) -> Look {
        let state = match self.phase {
            Phase::Counting(_) => State::Countdown(self.count_left()),
            Phase::Recording => State::Recording(self.seconds),
            Phase::Paused => State::Paused(self.seconds),
            _ => State::Ready,
        };
        Look { state, live: self.live }
    }

    pub fn icon_rows(&self) -> Vec<Row> {
        let first = |id, title: &str| Row::Item(Item::new(id, title).shortcut(shortcut()));
        match self.phase {
            Phase::Recording | Phase::Paused => vec![
                first(STOP, "Stop"),
                Item::new(PAUSE, if self.phase == Phase::Paused { "Resume" } else { "Pause" }).into(),
                Row::Separator,
                Item::new(RESTART, "Restart").into(),
                Item::new(DISCARD, "Discard").into(),
            ],
            Phase::Counting(_) => vec![first(START, "Cancel")],
            _ => vec![
                first(START, "New recording"),
                Item::new(LAST, "Last recording").enabled(self.kept.last.as_ref().is_some_and(|l| l.exists())).into(),
                Row::Separator,
                Item::new(ICONS, "Hide desktop icons").checked(self.kept.icons_hidden).into(),
                Row::Separator,
                Item::new(LIBRARY, "Library").into(),
                Item::new(OPEN, "Open Lightair").into(),
                Row::Separator,
                Item::new(QUIT, if cfg!(windows) { "Exit" } else { "Quit Lightair" }).into(),
            ],
        }
    }

    /// A row of the icon's menu, or of the small time's, was picked.
    pub fn picked(&mut self, id: u32, cx: &mut Context<Self>) {
        match id {
            START => self.click(cx),
            LAST => {
                if let Some(last) = self.kept.last.clone() {
                    cx.defer(move |cx| home::show_recording(&last, cx));
                }
            }
            ICONS => {
                self.kept.icons_hidden = !self.kept.icons_hidden;
                self.kept.save();
                if self.desk.made.is_none() {
                    desktop::hide_icons(self.kept.icons_hidden);
                }
                self.show_icon(cx);
            }
            LIBRARY => cx.defer(home::show_library),
            OPEN => cx.defer(home::show),
            QUIT => cx.defer(crate::shell::quit_sheet::request_quit),
            STOP => self.stop(cx),
            PAUSE => self.pause_or_resume(cx),
            RESTART => self.restart(cx),
            DISCARD => self.discard(cx),
            _ => {}
        }
    }
}

/// The desktop's icons hidden from the menu are there again once Lightair has quit.
pub fn show_desktop_icons_again() {
    if !super::may_use_screen() {
        return;
    }
    let mut kept = super::kept::Kept::load();
    if std::mem::take(&mut kept.icons_hidden) {
        desktop::hide_icons(false);
        kept.save();
    }
}

mod desktop {
    /// Hides the desktop's icons or shows them: the system's own switch (System Settings › Desktop
    /// & Dock › Show Items on Desktop), which it follows at once.
    #[cfg(target_os = "macos")]
    pub fn hide_icons(hide: bool) {
        use std::ffi::c_void;

        use objc2_foundation::NSString;
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            static kCFBooleanTrue: *const c_void;
            static kCFBooleanFalse: *const c_void;
            fn CFPreferencesSetAppValue(key: *const c_void, value: *const c_void, app: *const c_void);
            fn CFPreferencesAppSynchronize(app: *const c_void) -> bool;
        }
        let of = |s: &NSString| std::ptr::from_ref(s).cast::<c_void>();
        let (key, app) =
            (NSString::from_str("StandardHideDesktopIcons"), NSString::from_str("com.apple.WindowManager"));
        // SAFETY: strings and booleans, alive for the calls
        unsafe {
            CFPreferencesSetAppValue(of(&key), if hide { kCFBooleanTrue } else { kCFBooleanFalse }, of(&app));
            if !CFPreferencesAppSynchronize(of(&app)) {
                tracing::warn!("quick record: the desktop's icons couldn't be hidden or shown");
            }
        }
    }

    /// Windows: the desktop's own View › Show desktop icons, asked of its window.
    #[cfg(windows)]
    pub fn hide_icons(hide: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowExW, FindWindowW, IsWindowVisible, SendMessageW, WM_COMMAND,
        };
        const TOGGLE: usize = 0x7402;
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: names that end in a zero; windows that are gone answer null
        unsafe {
            let none = std::ptr::null_mut();
            let view_of = |parent| FindWindowExW(parent, none, wide("SHELLDLL_DefView").as_ptr(), std::ptr::null());
            let mut view = view_of(FindWindowW(wide("Progman").as_ptr(), std::ptr::null()));
            let mut worker = none;
            while view.is_null() {
                worker = FindWindowExW(none, worker, wide("WorkerW").as_ptr(), std::ptr::null());
                if worker.is_null() {
                    return;
                }
                view = view_of(worker);
            }
            let list = FindWindowExW(view, none, wide("SysListView32").as_ptr(), std::ptr::null());
            if (IsWindowVisible(list) == 0) != hide {
                SendMessageW(view, WM_COMMAND, TOGGLE, 0);
            }
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    pub fn hide_icons(_: bool) {}
}
