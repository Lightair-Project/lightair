//! The menu bar: macOS's; on Windows, the same menus less macOS's own (Settings and Exit in File,
//! About in Help), behind a menu button at the left of each main window's title bar
//! ([`menu_button`]) or, as Settings › General chooses, in a row under it ([`menu_bar`]). Items
//! use the window's actions, so each shows its shortcut.

use super::*;

#[cfg(windows)]
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::menu::{DropdownMenu, PopupMenu};

#[cfg(windows)]
thread_local! {
    /// The menu bars under the title bars, given the menus each time they change.
    static MENU_BARS: RefCell<Vec<WeakEntity<AppMenuBar>>> = const { RefCell::new(Vec::new()) };
}

/// Sets the app's menus: macOS's menu bar, and on Windows the menu bars under the title bars.
pub fn set_menus(cx: &mut App, menus: Vec<Menu>) {
    cx.set_menus(menus);
    #[cfg(windows)]
    {
        let owned = cx.get_menus().unwrap_or_default();
        gpui_kit::component::GlobalState::global_mut(cx).set_app_menus(owned);
        // later: this may run while a menu's own item is being handled
        cx.defer(|cx| {
            let bars: Vec<_> = MENU_BARS.with(|b| b.borrow().clone());
            let live: Vec<_> = bars.into_iter().filter(|b| b.update(cx, |bar, cx| bar.reload(cx)).is_ok()).collect();
            MENU_BARS.with(|b| *b.borrow_mut() = live);
        });
    }
}

/// Windows: a menu bar for a main window, showing the app's menus as they change.
#[cfg(windows)]
pub fn menu_bar(cx: &mut App) -> Entity<AppMenuBar> {
    let bar = AppMenuBar::new(cx);
    MENU_BARS.with(|b| b.borrow_mut().push(bar.downgrade()));
    bar
}

/// Windows: the menu button for the left of a title bar, three lines with the last one half as
/// long. A click lists the menus, each opening to its items.
pub(super) fn menu_button() -> impl IntoElement {
    let line = |w: f32| div().w(px(w)).h(px(1.5)).rounded(px(1.)).bg(tok::text_secondary());
    Button::new("app-menu")
        .ghost()
        .small()
        .accessibility_label("Menu")
        .child(div().flex().flex_col().items_start().gap(px(3.5)).child(line(14.)).child(line(14.)).child(line(7.)))
        // built on each opening, from the menus as they are then
        .dropdown_menu(|mut menu, window, cx| {
            let menus = gpui_kit::component::GlobalState::global(cx).app_menus().to_vec();
            for m in menus {
                let items = m.items;
                menu =
                    menu.submenu(m.name, window, cx, move |sub, window, cx| with_items(sub, items.clone(), window, cx));
            }
            menu
        })
}

/// A popup menu with an app menu's items.
fn with_items(
    mut menu: PopupMenu,
    items: Vec<OwnedMenuItem>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    for item in items {
        match item {
            OwnedMenuItem::Action { name, action, checked, disabled, .. } => {
                menu = menu.item(PopupMenuItem::new(name).action(action).checked(checked).disabled(disabled));
            }
            OwnedMenuItem::Separator => menu = menu.separator(),
            OwnedMenuItem::Submenu(sub) => {
                let items = sub.items;
                menu =
                    menu.submenu(sub.name, window, cx, move |m, window, cx| with_items(m, items.clone(), window, cx));
            }
            OwnedMenuItem::SystemMenu(_) => {}
        }
    }
    menu
}

actions!(
    lightair_menu,
    [
        About,
        Quit,
        HideApp,
        HideOthers,
        ShowAll,
        NewWorkspace,
        OpenWorkspace,
        AddExistingRecordings,
        ImportObsScenes,
        SetUpComputer,
        CloseWindow,
        Minimize,
        ZoomWindow,
        AddSceneMenu,
        AddImageObject,
        AddAvatarObject,
        AddVideoObject,
        AddTextObject,
        AddColourObject,
        AddTimerObject,
        AddScreenScenes,
        AddVerticalCanvas,
        ToggleRecord,
        PauseRecord,
        SplitRecord,
        StudioTakeMenu,
        GoLiveMenu,
        SaveClipMenu,
        KeyboardShortcuts,
        LightairHelp,
        ShowLogs,
        CopySystemInfo,
        RestartWithoutPlugins,
        RestartNormally,
        InstallPackage,
        ExportAsPackage,
        ExportWorkspaceWithPackages,
        ShowPackages
    ]
);

/// Lightair's documentation, opened by Help › Lightair Help.
const HELP_URL: &str = "https://docs.lightair.app";

/// The plain-text summary Help › Copy System Info puts on the clipboard: what a support request
/// needs. Cheap to gather (no permission, no camera probing); `scale` is the window's display's.
fn system_info(scale: f32, caps: &[String]) -> String {
    use std::fmt::Write;
    let encoders = crate::setup::Encoders::of(caps);
    let machine = crate::machine::now();
    let mut text = format!("Lightair {}\n", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(text, "OS: {} {}", crate::ui::OS, machine.os_version);
    let _ = writeln!(
        text,
        "CPU: {}, {} cores ({} logical)",
        machine.cpu_name.as_deref().unwrap_or("unknown"),
        machine.physical_cores,
        machine.logical_cores
    );
    let _ = writeln!(text, "Memory: {:.1} GB", machine.memory_total as f64 / (1u64 << 30) as f64);
    let gpus: Vec<&str> = machine.gpus.iter().map(|g| g.model.as_str()).collect();
    let _ = writeln!(text, "GPU: {}", if gpus.is_empty() { "unknown".into() } else { gpus.join(", ") });
    for d in crate::setup::displays() {
        let hz = d.hz.map_or(String::new(), |hz| format!(" at {hz:.0} Hz"));
        let main = if d.main { " (main)" } else { "" };
        let _ = writeln!(text, "Display: {} {}×{}{hz}{main}", d.name, d.pixels.0, d.pixels.1);
    }
    let _ = writeln!(text, "Display scale: {scale}× (the window's display)");
    if let Some(mic) = lightair_host::devices::input_devices().into_iter().find(|d| d.default) {
        let _ = writeln!(text, "Audio input: {}, {} Hz", mic.name, mic.sample_rate);
    }
    let hardware = encoders.h264.map(|maker| format!("H.264 ({maker})"));
    let mut found: Vec<String> = hardware.into_iter().collect();
    if encoders.hevc {
        found.push("HEVC".into());
    }
    if encoders.prores {
        found.push("ProRes".into());
    }
    if encoders.x264 {
        found.push("H.264 (software)".into());
    }
    let _ = writeln!(text, "Encoders: {}", if found.is_empty() { "none".into() } else { found.join(", ") });
    text
}

fn act(name: &str, action: impl Action) -> MenuItem {
    MenuItem::action(name.to_string(), action)
}

/// `items` on Windows; none elsewhere.
fn windows_only(items: impl IntoIterator<Item = MenuItem>) -> Vec<MenuItem> {
    if cfg!(windows) { items.into_iter().collect() } else { Vec::new() }
}

/// A menu with more items at its end.
trait MenuWith {
    fn with(self, items: Vec<MenuItem>) -> Self;
}

impl MenuWith for Menu {
    fn with(mut self, items: Vec<MenuItem>) -> Menu {
        self.items.extend(items);
        self
    }
}

/// The menus, in order; `shown` says which panels are showing (checked in the Window menu).
pub fn menus(shown: &dyn Fn(&str) -> bool) -> Vec<Menu> {
    place_menus(super::dock_windows::DockPlace::Live, None, shown)
}

/// The menus while a place's dock shows: the Editor's Window menu lists its own panels and
/// layouts (`layout` is the one in use).
pub(super) fn place_menus(
    place: super::dock_windows::DockPlace,
    layout: Option<&str>,
    shown: &dyn Fn(&str) -> bool,
) -> Vec<Menu> {
    let editor = place == super::dock_windows::DockPlace::Editor;
    let on = |name: &str| layout == Some(name);
    let window_menu = if editor {
        Menu::new("Window").items(
            [act("Minimize", Minimize), act(if cfg!(windows) { "Maximize" } else { "Zoom" }, ZoomWindow)]
                .into_iter()
                .chain(super::dock_windows::place_panel_items(place, shown))
                .chain([
                    MenuItem::separator(),
                    MenuItem::action("Edit Layout", LayoutEdit).checked(on("Edit")),
                    MenuItem::action("Audio Layout", LayoutLive).checked(on("Audio")),
                    MenuItem::action("Canvas and Timeline", LayoutMinimal).checked(on("Canvas and timeline")),
                    MenuItem::separator(),
                    act("Canvas on Another Display", super::dock_windows::EditorCanvasDisplay),
                    act("Reset Layout", super::dock_windows::ResetLayout),
                ]),
        )
    } else {
        // every panel: a checked one is showing (chosen: brought forward); an unchecked one
        // opens in a window of its own
        Menu::new("Window").items(
            [act("Minimize", Minimize), act(if cfg!(windows) { "Maximize" } else { "Zoom" }, ZoomWindow)]
                .into_iter()
                .chain(super::dock_windows::panel_items(shown))
                .chain([MenuItem::separator(), act("Reset Layout", super::dock_windows::ResetLayout)]),
        )
    };
    let layout_menu = if editor {
        Menu::new("Layout").items([
            MenuItem::action("Edit", LayoutEdit).checked(on("Edit")),
            MenuItem::action("Audio", LayoutLive).checked(on("Audio")),
            MenuItem::action("Canvas and Timeline", LayoutMinimal).checked(on("Canvas and timeline")),
            MenuItem::separator(),
            act("Reset Layout", super::dock_windows::ResetLayout),
        ])
    } else {
        Menu::new("Layout").items([
            act("Edit", LayoutEdit),
            act("Live", LayoutLive),
            act("Minimal", LayoutMinimal),
            MenuItem::separator(),
            act("Save Panels as a New Layout", SaveLayoutMode),
            act("Reset Layout", super::dock_windows::ResetLayout),
        ])
    };
    let mut menus = vec![
        #[cfg(not(windows))]
        Menu::new("Lightair").items([
            act("About Lightair", About),
            MenuItem::separator(),
            act("Settings…", OpenSettings),
            act("Set Up for This Computer…", SetUpComputer),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            act("Hide Lightair", HideApp),
            act("Hide Others", HideOthers),
            act("Show All", ShowAll),
            MenuItem::separator(),
            act("Quit Lightair", Quit),
        ]),
        Menu::new("File")
            .items([
                act("New Workspace…", NewWorkspace),
                act("Open Workspace…", OpenWorkspace),
                MenuItem::separator(),
                act("Add Existing Recordings…", AddExistingRecordings),
                act("Import OBS Scenes…", ImportObsScenes),
                MenuItem::separator(),
                act("Install Package…", InstallPackage),
                act("Export as Package…", ExportAsPackage),
                act("Export Workspace with Packages…", ExportWorkspaceWithPackages),
                MenuItem::separator(),
                act("Close Window", CloseWindow),
            ])
            // Windows: what macOS has in the app's own menu
            .with(windows_only([
                MenuItem::separator(),
                act("Settings…", OpenSettings),
                act("Set Up for This Computer…", SetUpComputer),
                MenuItem::separator(),
                act("Exit", Quit),
            ])),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", CutSelection, OsAction::Cut),
            MenuItem::os_action("Copy", CopySelection, OsAction::Copy),
            MenuItem::os_action("Paste", PasteObjects, OsAction::Paste),
            act("Duplicate", DuplicateSelection),
            act("Delete", DeleteSelection),
            MenuItem::separator(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            act("Rename", RenameSelection),
            act("Group", GroupSelection),
            act("Ungroup", UngroupSelection),
        ]),
        Menu::new("View").items([
            act("Library", ShowLibrary),
            act("Live", ShowLive),
            act("Editor", ShowEditor),
            MenuItem::separator(),
            MenuItem::submenu(layout_menu),
            MenuItem::separator(),
            act("Zoom In", ZoomIn),
            act("Zoom Out", ZoomOut),
            act("Zoom to Fit", ZoomToFit),
            act("Actual Size", ZoomToActual),
            MenuItem::separator(),
        ]
        .into_iter()
        .chain(super::projectors::view_items())
        .chain([MenuItem::separator(), act("Command Palette…", OpenPalette)])),
        Menu::new("Object").items([
            act("New Scene", AddSceneMenu),
            act("Screen Recording Scenes", AddScreenScenes),
            MenuItem::separator(),
            act("Add Image…", AddImageObject),
            act("Add Video…", AddVideoObject),
            act("Add Avatar…", AddAvatarObject),
            act("Add Text", AddTextObject),
            act("Add Colour", AddColourObject),
            act("Add Timer", AddTimerObject),
            act("New Empty", CreateEmpty),
            MenuItem::separator(),
            act("Bring to Front", BringToFront),
            act("Bring Forward", BringForward),
            act("Send Backward", SendBackward),
            act("Send to Back", SendToBack),
            MenuItem::separator(),
            act("Show or Hide", ToggleObjectVisible),
            act("Lock or Unlock", ToggleObjectLocked),
            act("Fill Canvas", FillCanvas),
            MenuItem::separator(),
            act("Add Vertical Canvas", AddVerticalCanvas),
        ]),
        Menu::new("Record").items([
            act("Record or Stop", ToggleRecord),
            act("Pause or Resume", PauseRecord),
            act("Add Marker", AddMarker),
            act("Continue in a New File", SplitRecord),
            MenuItem::separator(),
            act("Record Raw", StudioTakeMenu),
            MenuItem::separator(),
            act("Go Live…", GoLiveMenu),
            act("Save Clip", SaveClipMenu),
            MenuItem::separator(),
            act("Mute or Unmute Microphones", ToggleMics),
        ]),
        window_menu,
        Menu::new("Help")
            .items([
                act("Lightair Help", LightairHelp),
                act("Keyboard Shortcuts", KeyboardShortcuts),
                MenuItem::separator(),
                act("Show Logs", ShowLogs),
                act(&crate::l10n::t!("help-copy-system-info"), CopySystemInfo),
                MenuItem::separator(),
                // safe mode (safe_mode.rs): plugins off until the next launch
                if crate::safe_mode::on() {
                    act("Restart Normally", RestartNormally)
                } else {
                    act("Restart Without Plugins", RestartWithoutPlugins)
                },
            ])
            .with(windows_only([MenuItem::separator(), act("About Lightair", About)])),
    ];
    // the Editor: its own menus after Edit, and not Live's Object and Record
    if editor {
        use crate::editor::commands::{Menu as EditorMenu, menu_items};
        menus.retain(|m| m.name != "Object" && m.name != "Record");
        let at = menus.iter().position(|m| m.name == "Edit").map_or(menus.len(), |i| i + 1);
        for (n, menu) in EditorMenu::ALL.into_iter().enumerate() {
            menus.insert(at + n, Menu::new(menu.title()).items(menu_items(menu)));
        }
    }
    menus
}

/// Switches the app's language (`prefs.language`'s values): the menus are made again in it and
/// every window draws again, so whatever is drawn with `t!` follows at once.
pub fn set_language(choice: &str, cx: &mut App) -> String {
    let language = crate::l10n::set_language(choice);
    // later: Settings and the check driver call this while the main window is being updated
    cx.defer(|cx| {
        match super::dock_windows::shell(cx) {
            Some(shell) => shell.update(cx, |s, cx| s.refresh_window_menu(cx)),
            None => set_menus(cx, menus(&|_| false)),
        }
        cx.refresh_windows();
    });
    language
}

/// What the app does whatever window is in front.
pub fn bind(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| super::quit_sheet::request_quit(cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &LightairHelp, cx| cx.open_url(HELP_URL));
    cx.on_action(|_: &ShowLogs, _| crate::crash::reveal_logs());
    cx.on_action(|_: &RestartWithoutPlugins, cx| crate::safe_mode::restart(true, cx));
    cx.on_action(|_: &RestartNormally, cx| crate::safe_mode::restart(false, cx));
    cx.bind_keys([
        KeyBinding::new(crate::ui::key("cmd-q"), Quit, None),
        KeyBinding::new(crate::ui::key("cmd-h"), HideApp, None),
        KeyBinding::new(crate::ui::key("cmd-alt-h"), HideOthers, None),
        KeyBinding::new(crate::ui::key("cmd-n"), NewWorkspace, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-o"), OpenWorkspace, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-w"), CloseWindow, Some("Studio")),
        KeyBinding::new(crate::ui::key("cmd-r"), ToggleRecord, Some("Studio")),
    ]);
    super::dock_windows::bind(cx);
    super::projectors::bind(cx);
    // the Editor's menu items run its commands
    crate::editor::commands::bind(
        cx,
        std::rc::Rc::new(|cmd, cx| super::dock_windows::with_editor(cx, move |e, cx| e.run(cmd, cx))),
    );
    set_menus(cx, menus(&|_| false));
}

impl StudioWindow {
    /// The window's handlers for the menu's actions.
    pub(super) fn menu_actions(&self, el: Div, cx: &mut Context<Self>) -> Div {
        el.on_action(cx.listener(|this, _: &About, _, cx| this.open_settings(settings::Page::About, cx)))
            .on_action(
                cx.listener(|this, _: &KeyboardShortcuts, _, cx| this.open_settings(settings::Page::Shortcuts, cx)),
            )
            .on_action(cx.listener(|this, _: &CopySystemInfo, window, cx| {
                let caps = this.studio.read(cx).engine().capabilities.encoders.clone();
                let text = system_info(window.scale_factor(), &caps);
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }))
            .on_action(cx.listener(|this, _: &NewWorkspace, window, cx| {
                this.show_place(Place::Library, cx);
                this.library.update(cx, |l, cx| l.start_new_workspace(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenWorkspace, _, cx| this.show_place(Place::Library, cx)))
            .on_action(cx.listener(|this, _: &AddExistingRecordings, window, cx| {
                this.show_place(Place::Library, cx);
                this.library.update(cx, |l, cx| l.add_existing(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ImportObsScenes, window, cx| this.import_obs(window, cx)))
            .on_action(cx.listener(|this, _: &SetUpComputer, _, cx| this.open_setup(cx)))
            .on_action(cx.listener(|this, _: &InstallPackage, window, cx| this.pick_package_files(window, cx)))
            .on_action(
                cx.listener(|this, _: &ExportAsPackage, window, cx| this.export_selection_as_package(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ExportWorkspaceWithPackages, window, cx| {
                this.export_workspace_with_packages(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowPackages, _, cx| this.show_panel("packages", cx)))
            .on_action(cx.listener(|_, _: &CloseWindow, window, cx| {
                // hidden, like its close button
                if super::quit_sheet::allow_close(cx) {
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(|_, _: &Minimize, window, _| window.minimize_window()))
            .on_action(cx.listener(|_, _: &ZoomWindow, window, _| window.zoom_window()))
            .on_action(cx.listener(|this, _: &AddSceneMenu, _, cx| this.add_scene(cx)))
            .on_action(cx.listener(|this, _: &AddImageObject, window, cx| this.add_image(window, cx)))
            .on_action(cx.listener(|this, _: &AddAvatarObject, window, cx| this.add_avatar(window, cx)))
            .on_action(cx.listener(|this, _: &AddVideoObject, window, cx| this.add_video(window, cx)))
            .on_action(cx.listener(|this, _: &AddTextObject, _, cx| this.add_text(cx)))
            .on_action(cx.listener(|this, _: &AddColourObject, _, cx| this.add_colour(cx)))
            .on_action(cx.listener(|this, _: &AddTimerObject, _, cx| this.add_timer(cx)))
            .on_action(cx.listener(|this, _: &AddScreenScenes, _, cx| this.add_screen_layouts(cx)))
            .on_action(cx.listener(|this, _: &AddVerticalCanvas, _, cx| this.add_vertical(cx)))
            .on_action(cx.listener(|this, _: &ToggleRecord, _, cx| this.record_click(cx)))
            .on_action(
                cx.listener(|this, _: &PauseRecord, _, cx| this.studio.update(cx, |s, cx| s.pause_recording(cx))),
            )
            .on_action(
                cx.listener(|this, _: &SplitRecord, _, cx| this.studio.update(cx, |s, cx| s.split_recording(cx))),
            )
            .on_action(cx.listener(|this, _: &StudioTakeMenu, _, cx| this.studio_take(cx)))
            .on_action(cx.listener(|this, _: &GoLiveMenu, _, cx| this.open_go_live(cx)))
            .on_action(cx.listener(|this, _: &SaveClipMenu, _, cx| this.studio.update(cx, |s, cx| s.save_clip(cx))))
    }
}
