//! Lightair's own window. Closing it hides it: its view goes on (Chromium, the shortcuts, the
//! clocks and a show run inside it), and the Dock, the icon and "Open Lightair" bring it back as it
//! was. Quitting is ⌘Q, the icon's menu and the Dock's.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::Project;
use lightair_store::recordings::Index;

use super::after::Mark;
use super::make::Job;
use super::{Notice, global};
use crate::shell::{Place, StudioWindow};
use crate::studio::Studio;

struct Home {
    window: AnyWindowHandle,
    view: WeakEntity<StudioWindow>,
    studio: Entity<Studio>,
}

impl gpui_kit::Global for Home {}

/// Once, with Lightair's window.
pub fn start(window: AnyWindowHandle, view: &Entity<StudioWindow>, studio: &Entity<Studio>, cx: &mut App) {
    cx.set_global(Home { window, view: view.downgrade(), studio: studio.clone() });
    #[cfg(target_os = "macos")]
    dock::follow(cx);
}

/// The window's close button, ⌘W and Alt+F4: it hides, whatever is running, and stays. `false`
/// when there's no window to hide yet (it closes then).
pub fn close(cx: &mut App) -> bool {
    let Some(window) = cx.try_global::<Home>().map(|h| h.window) else { return false };
    // later: this runs inside the window's own update, and hiding calls it back
    cx.spawn(async move |cx| {
        let full = window
            .update(cx, |_, window, _| {
                let full = window.is_fullscreen();
                if full {
                    window.toggle_fullscreen();
                }
                full
            })
            .unwrap_or(false);
        if full {
            // (hidden while full screen, it would leave an empty Space behind)
            cx.background_executor().timer(Duration::from_millis(900)).await;
        }
        let handle = window.update(cx, |_, window, _| super::surfaces::handle_of(window)).ok().flatten();
        if handle.is_some() {
            show_native(window, false, cx);
            cx.update(stays);
        }
    })
    .detach();
    true
}

/// The first time closing hid the window: that Lightair is still there.
fn stays(cx: &mut App) {
    let Some(q) = global(cx) else { return };
    q.update(cx, |q, cx| {
        if std::mem::replace(&mut q.kept.stays_said, true) {
            return;
        }
        q.kept.save();
        let detail = if cfg!(windows) {
            "Open it or exit from its icon by the clock."
        } else {
            "Open it from the Dock or the menu bar."
        };
        q.say(Notice { by_icon: true, ..Notice::new("Lightair is still running", Some(detail.into())) }, cx);
    });
}

/// Shows Lightair's window as it was, in front.
pub fn show(cx: &mut App) {
    let Some(window) = cx.try_global::<Home>().map(|h| h.window) else { return };
    cx.spawn(async move |cx| {
        show_native(window, true, cx);
        if super::may_use_screen() {
            let _ = window.update(cx, |_, window, _| window.activate_window());
            cx.update(|cx| cx.activate(true));
        }
    })
    .detach();
}

/// Shows or hides the window. Outside an update: the system calls the window back from in here.
fn show_native(window: AnyWindowHandle, show: bool, cx: &mut AsyncApp) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let raw = window.update(cx, |_, window, _| HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()));
    match raw {
        #[cfg(target_os = "macos")]
        Ok(Some(RawWindowHandle::AppKit(h))) => unsafe {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
            let view = h.ns_view.as_ptr() as *mut AnyObject;
            let ns: *mut AnyObject = msg_send![view, window];
            if ns.is_null() {
                return;
            }
            let none = std::ptr::null::<AnyObject>();
            if show {
                let small: bool = msg_send![ns, isMiniaturized];
                if small {
                    let _: () = msg_send![ns, deminiaturize: none];
                }
                let _: () = msg_send![ns, orderFront: none];
            } else {
                let _: () = msg_send![ns, orderOut: none];
            }
        },
        #[cfg(windows)]
        Ok(Some(RawWindowHandle::Win32(h))) => unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_HIDE, SW_RESTORE, SW_SHOW, ShowWindow};
            let hwnd = h.hwnd.get() as *mut std::ffi::c_void;
            let how = match (show, IsIconic(hwnd) != 0) {
                (false, _) => SW_HIDE,
                (true, true) => SW_RESTORE,
                (true, false) => SW_SHOW,
            };
            ShowWindow(hwnd, how);
        },
        _ => {
            let _ = show;
        }
    }
}

/// The workspace that's open: its Library gets the recordings.
pub fn workspace(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Home>()?.studio.read(cx).workspace_dir()
}

fn with_view(cx: &mut App, f: impl FnOnce(&mut StudioWindow, &mut Context<StudioWindow>)) {
    if let Some(view) = cx.try_global::<Home>().map(|h| h.view.clone()) {
        let _ = view.update(cx, f);
    }
}

/// Something was put in the Library from here.
pub fn library_changed(cx: &mut App) {
    with_view(cx, |w, cx| w.library.update(cx, |l, cx| l.reload(cx)));
}

/// Lightair at its Library.
pub fn show_library(cx: &mut App) {
    with_view(cx, |w, cx| w.show_place(Place::Library, cx));
    show(cx);
}

/// Lightair at a recording in its Library, played.
pub fn show_recording(folder: &Path, cx: &mut App) {
    show_library(cx);
    let Some(dir) = workspace(cx) else { return };
    let index = Index::load(&dir);
    let Some(id) = index.items.iter().find(|i| i.files.iter().any(|f| f.path.starts_with(folder))).map(|i| i.id) else {
        return;
    };
    with_view(cx, |w, cx| w.library.update(cx, |l, cx| l.play(&dir, id, cx)));
}

/// Lightair at its Editor with a quick recording as a project of its own: the one made for it before,
/// when it's there, else a new one. What was open is saved, and stays as it was.
pub fn edit(job: Arc<Job>, cx: &mut App) {
    let Some(ws) = workspace(cx) else { return show(cx) };
    let made = cx.background_executor().spawn(async move {
        let before = Mark::read(&job.folder).and_then(|m| m.project);
        if let Some(id) = before.filter(|id| Project::load(&ws, *id).is_ok()) {
            return Some(id);
        }
        let mut p = job.project()?.clone();
        // (one deleted from the Editor isn't brought back by its number)
        p.id = Id::new();
        p.proxies = crate::prefs::load_from(&crate::prefs::path()).editor.proxies;
        p.save(&ws).inspect_err(|e| tracing::warn!(%e, "quick record: its project couldn't be saved")).ok()?;
        Mark::change(&job.folder, |m| m.project = Some(p.id));
        Some(p.id)
    });
    cx.spawn(async move |cx| {
        let made = made.await;
        cx.update(|cx| {
            with_view(cx, |w, cx| {
                w.show_place(Place::Editor, cx);
                if let Some(id) = made {
                    w.editor.update(cx, |e, cx| e.open_project(id, cx));
                }
            });
            show(cx);
            if let Some(q) = global(cx).filter(|_| made.is_none()) {
                q.update(cx, |q, cx| q.say(Notice::warning("The recording couldn’t be opened", None), cx));
            }
        });
    })
    .detach();
}

/// A click on Lightair in the Dock. GPUI tells of it only when no window at all is on screen, and one of
/// Quick Record's own may be.
#[cfg(target_os = "macos")]
mod dock {
    use std::sync::OnceLock;

    use futures_channel::mpsc::{UnboundedSender, unbounded};
    use futures_util::StreamExt;
    use gpui_kit::App;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
    use objc2::sel;

    static CLICKED: OnceLock<UnboundedSender<()>> = OnceLock::new();

    pub fn follow(cx: &mut App) {
        let (tx, mut rx) = unbounded();
        if CLICKED.set(tx).is_err() {
            return;
        }
        cx.spawn(async move |cx| {
            while rx.next().await.is_some() {
                cx.update(super::show);
            }
        })
        .detach();
        let Some(class) = AnyClass::get(c"GPUIApplicationDelegate") else {
            return tracing::warn!("the Dock's clicks: no application delegate to follow");
        };
        type Reopen = extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject, Bool) -> Bool;
        let imp: Reopen = reopen;
        // SAFETY: the method's own signature (`B@:@B`), replaced once, on the main thread
        unsafe {
            objc2::ffi::class_replaceMethod(
                class as *const AnyClass as *mut _,
                sel!(applicationShouldHandleReopen:hasVisibleWindows:),
                std::mem::transmute::<Reopen, unsafe extern "C-unwind" fn()>(imp),
                c"B@:@B".as_ptr(),
            );
        }
    }

    extern "C-unwind" fn reopen(_: &AnyObject, _: Sel, _: *mut AnyObject, _: Bool) -> Bool {
        if let Some(tx) = CLICKED.get() {
            let _ = tx.unbounded_send(());
        }
        Bool::YES
    }
}
