//! Test copies only (`crate::secrets::test_hooks`: the shipped app is built without them):
//! `LIGHTAIR_OPEN=check-driver` with `LIGHTAIR_CHECK_FILE=<file>` steps the
//! window through what a check needs to look at, one command at a time, so a script can capture
//! each state from a single running Lightair (no relaunching, no clicking). Each time the file's
//! contents change, its last line runs, and "CHECK done <command>" is logged.
//!
//! Commands: `add-avatar <file>`, `select <object name>`, `library`, `close` (sheets and the first-run setup), `keys-open`,
//! `press <keys>` (keys sent to the window, e.g. "ctrl-alt-1"), `capture-key <expression>`,
//! `expression <i>` (as its global shortcut does), `set <json>` (merged into the selected
//! object's source settings), `anchor-sheet`, `accessory <anchor key> <file>`, `pin <anchor key>`,
//! `drop-tree <object name|-> <above|into|below> <paths…>`, `drop-assets <paths…>`, `save-scene`, `undo`,
//! `scroll <px>`, `settings-shortcuts`, `settings-voices`, `say <text>`, `voice-level`, `test-event <kind>`,
//! `feed-script <file>` (chat, live data and widget buttons at set times), `nest-scene <scene name>`, `guest-add`, `guest-admit [name]`, `guest-decline [name]`, `guest-stop [name]` (its link revoked), `guest-copy [name]`, `guest-log [name]`, `guest-new <name>`, `guest-sheet <name>`, `guest-preset <preset>`, `guest-fake <name>|<json>` (a guest's state made up), `guest-net <lenient|strict|blocked|real>`, `guest-overview`, `guest-stop-warning`, `guest-settings`, `guest-connect`, `guest-token <token>`, `guest-test <relay|storage>` (remote guests), `network-sheet [address]` / `network-add <address>` (Add › Network stream), `add-widget <kind>`, `add-package-widget <folder>`, `widget-test <kind>` / `widget-placeholder <on|off>` (the selected widget),
//! `assets-open <folder>`, `cohost-window <page>`, `cohost <avatar file>` (an AI co-host object),
//! `install <package id>` (from Lightair's catalog, as the co-host's Install button does),
//! `revoke <package id> <permission>` (Take back), `piair-call <method> <json>` (one of PiAir's calls),
//! `full-access-ask` (the full-access question with sample text; nothing installs),
//! `streamer-policy <json>` (AI streamer mode's policy), `streamer-log` (the action log, logged),
//! `permission-allow` / `permission-deny` (answer the optional-permission sheet), `api <method> <json>`,
//! `grants <package id>`, `editor`, `editor-add <paths…>`, `editor-relink [folder]` (Relink media's sheet), `editor-item <Library item id>`, `editor-kind <kind>` (the Looks panel's), `editor-canvas-text` (the picked text's words typed on the canvas), `editor-comp <what>` (the compositions' screens: `block <id>`, `pick`, `expand`, `batch <file>`, `batch-done`, `preview <file>`, `new-sheet`, `sheet-pick <n>`), `editor-font <open|family>` (the first text's font picker open, or a font put on it), `editor-bg <more|edit|close|preset>`, `editor-frame <kind|off> [dark]`, `export-all [preset]`, `layout <name>`, `reset-layout`,
//! `window <panel>` (Window › a panel), `float <panel>`, `dock <panel>` (back in the main window), `close-panel <panel>`, `canvas-display`,
//! `select-panel <panel>`, `stream <platform|presets>` (the Stream panel's card open), `dock-log`, `window-menu` (the menus logged),
//! `dest <platform>` (Add destination at its details), `dest-sign-in` (its Sign in button),
//! `dest-edit [twitch]` (a Kick or Twitch destination added, its sheet open), `dest-advanced [cqp|vbr]` (its own
//! quality with Advanced open), `dest-scroll <px>` (that sheet scrolled),
//! `canvas <w>x<h> [copy]`, `canvas show <n>`, `mouse-move <x,y>[>x1,y1]`, `mouse-drag <x0,y0>x1,y1> [alt]`, `handles` (the selected object's handles in window points, its layout and source size, logged), `program-shot <file>` (the program as composed, a PNG), `setup [step]`,
//! `setup-answer <stream|record|both> <fast|talking>`, `setup-upload [kbps]` (tested, or taken as measured), `setup-apply`, `setup-log`
//! (first-run setup: `shell/onboarding.rs`), `studio-take` (a Studio take started or stopped), `follow-zoom` (the Toggle zoom key),
//! `minimise` / `unminimise` (the main window to the Dock and back), `raise` / `lower` (the window, and the panels in windows of their own, in front without taking
//! the keyboard, so it draws for a capture; then back behind), `add-vertical` (a vertical canvas beside the first, side by side), `library-play <path>` (the Library playing a file), `library-take <folder>` (a Studio take, composed), `mixer-effect <n>` (the first track with one's nth effect, as a click on
//! its mixer row opens it), `resize [main] <w>x<h>` (the panels in
//! windows of their own, or the main window, as dragging their edge does), `appearance <system|dark|light>`
//! (this run only), `language <system|tag>` (this run only; the Help menu logged in it), `settings-general`, `settings-recording`, `settings-streaming`, `settings-permissions`, `settings-search <text>`, `settings-page <name>` (a search left in place), `dns <system|cloudflare|google|quad9|mullvad|custom>`
//! (Settings › Streaming's DNS choice), `vcam-panel`, `vcam-shows`, `vcam-window` (the virtual camera's
//! panel, its list of scenes, its window), `soak-dest <rtmp address> <key>` / `soak-record-folder <dir>` / `soak-sample <file>` (`cargo xtask soak`), `settings-camera`, `canvas-edit [n]` (Settings › Canvases,
//! the nth canvas's editor open), `input <move|click|key> …` (a made-up pointer on test films), `quick …` (Quick Record in a window of its own: `quick/check.rs`), `studio-mode [off]`, `scopes [preview]` (the Studio's Scopes panel open on the Program or the Preview).

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::*;
use lightair_model::{Command, Id};

use super::file_drop::DropTo;
use super::hierarchy::TreeDrop;
use super::{ROTATE_OFFSET, StudioWindow};
use crate::geometry::{self as geo, CORNERS};

impl StudioWindow {
    pub(super) fn start_check_driver(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = crate::secrets::hook_var("LIGHTAIR_CHECK_FILE").map(PathBuf::from) else { return };
        cx.spawn_in(window, async move |this, cx| {
            let mut last = String::new();
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let text = std::fs::read_to_string(&file).unwrap_or_default();
                if text == last {
                    continue;
                }
                last = text.clone();
                let Some(line) = text.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string) else {
                    continue;
                };
                if this.update_in(cx, |this, window, cx| this.check_command(&line, window, cx)).is_err() {
                    break;
                }
                tracing::info!("CHECK done {line}");
            }
        })
        .detach();
    }

    fn object_named(&self, name: &str, cx: &App) -> Option<Id> {
        let studio = self.studio.read(cx);
        let scene = studio.selected_scene.and_then(|s| studio.workspace().scene(s))?;
        scene.objects.iter().find(|o| o.name == name).map(|o| o.id)
    }

    fn check_command(&mut self, line: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cmd, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        let workspace = self.studio.read(cx).workspace().clone();
        let selected_source = || {
            let studio = self.studio.read(cx);
            let scene = studio.selected_scene.and_then(|s| studio.workspace().scene(s))?;
            scene.object(studio.selected_object?)?.source
        };
        match cmd {
            #[cfg(feature = "test-hooks")]
            "quick" => {
                let line = rest.to_string();
                cx.defer(move |cx| crate::quick::check::command(&line, cx));
            }
            "setup" | "setup-answer" | "setup-upload" | "setup-apply" | "setup-log" => self.check_setup(cmd, rest, cx),
            // in front without becoming the active app (the keyboard stays where it is), so it draws
            // and a capture of it is current; `lower` puts it back behind
            "raise" | "lower" => {
                order_window(window, cmd == "raise");
                window.refresh();
                // the panels in windows of their own too
                let front = cmd == "raise";
                for (handle, _) in self.dock_windows.clone() {
                    let _ = handle.update(cx, |_, window, _| {
                        order_window(window, front);
                        window.refresh();
                    });
                }
                // and the virtual camera's window
                if let Some(handle) = self.vcam_window_handle() {
                    let _ = handle.update(cx, |_, window, _| {
                        order_window(window, front);
                        window.refresh();
                    });
                }
            }
            // the main window minimised to the Dock, or back (the background throttling's check)
            "minimise" | "unminimise" => minimise_window(window, cmd == "minimise"),
            // the virtual camera's panel opened or shut, its list of scenes, its window
            "vcam-panel" => self.toggle_vcam_panel(cx),
            "vcam-shows" => self.toggle_vcam_shows(cx),
            "vcam-window" => self.toggle_vcam_window(window, cx),
            "settings-camera" => self.open_settings(super::settings::Page::Camera, cx),
            // the panels in windows of their own (or with `main`, the main window) this size
            // (points), as dragging their edge does
            "resize" => {
                let (main, rest) = match rest.strip_prefix("main ") {
                    Some(r) => (true, r),
                    None => (false, rest),
                };
                if let Some((w, h)) = rest.split_once('x').and_then(|(w, h)| Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))) {
                    if main {
                        window.resize(size(px(w), px(h)));
                    }
                    for (handle, _) in self.dock_windows.clone().into_iter().filter(|_| !main) {
                        let _ = handle.update(cx, |_, window, _| window.resize(size(px(w), px(h))));
                    }
                }
            }
            // the mixer's ask to see a track's effect (its row clicked): `mixer-effect <n>`, the
            // first track's nth effect (from 0)
            "mixer-effect" => {
                let n = rest.trim().parse::<usize>().unwrap_or(0);
                let ws = self.studio.read(cx).workspace().clone();
                if let Some(t) = ws.tracks.iter().find(|t| t.effects.len() > n) {
                    let req = crate::studio::UiRequest::OpenEffect(lightair_model::MixerStrip::Track(t.id), t.effects[n].id);
                    self.take_ui_request(req, window, cx);
                }
            }
            "cohost" => {
                let id = self.avatar_library.for_file(std::path::Path::new(rest));
                self.avatar_library.save();
                if let Some(e) = self.avatar_library.get(id).cloned() {
                    self.add_cohost_object(&e, cx);
                }
            }
            // take a package's permission back, as the Packages panel's Take back does
            "revoke" => {
                if let Some((id, permission)) = rest.split_once(' ') {
                    crate::grants::revoke(id, permission.trim());
                }
            }
            // one of PiAir's calls, answered as PiAir's would be (its permissions checked)
            // answers the open request for optional permissions: every one ticked is allowed
            "permission-allow" | "permission-deny" => {
                let allow = cmd == "permission-allow";
                if let Some((r, ticks)) = self.packages.permission_ask.take() {
                    let allowed: Vec<String> = if allow {
                        r.permissions.iter().zip(&ticks).filter(|(_, t)| **t).map(|(p, _)| p.clone()).collect()
                    } else {
                        Vec::new()
                    };
                    tracing::info!(package = %r.name, reason = %r.reason, asked = ?r.permissions, ?allowed, "CHECK permission sheet");
                    r.answer(allowed);
                } else {
                    tracing::info!("CHECK permission sheet: none open");
                }
            }
            // a remote API method, as Lightair Live's Remote calls it
            "api" => {
                let (method, params) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let params = serde_json::from_str(params).unwrap_or(serde_json::json!({}));
                let call = lightair_remote::Call::new("check", method, params);
                let result = self.remote_call(&call, cx);
                tracing::info!(method, ?result, "CHECK api");
            }
            // the soak harness (`cargo xtask soak`): `soak-dest <rtmp address> <key>` (a custom
            // destination whose key is held for the run) and `soak-sample <file>` (one JSON line
            // appended: the app's stats, the outputs' state and the audio shortfall counters)
            "soak-dest" => {
                let (server, key) = rest.split_once(' ').unwrap_or((rest, "soak"));
                let destination = lightair_model::Destination {
                    id: Id::new(),
                    name: "Soak".into(),
                    server: server.trim().into(),
                    enabled: true,
                    canvas: None,
                    platform: Some("custom".into()),
                    encoding: None,
                    audio_mix: None,
                    vod_mix: None,
                    chat: None,
                    options: Default::default(),
                };
                let set = crate::secrets::set_stream_key(destination.id, key.trim());
                let added = self.studio.update(cx, |s, cx| s.execute(Command::AddDestination { destination }, cx).is_ok());
                tracing::info!(added, key_held = set.is_ok(), "CHECK soak-dest");
            }
            // the soak destination's extras, as JSON: `{"av1":true, "backup":{"server","key","after_s"},
            // "srt_listen":{"port","latency_ms","passphrase"}, "server":"…"}` (checks of AV1,
            // backup streams and the SRT listener)
            "dest-extras" => {
                let v: serde_json::Value = serde_json::from_str(rest).unwrap_or_default();
                let found = workspace.outputs.destinations.iter().find(|d| d.name == "Soak").cloned();
                if let Some(mut d) = found {
                    if v["av1"].as_bool().unwrap_or(false) {
                        d.encoding = Some(lightair_model::Encoding {
                            encoder: lightair_model::VideoEncoder::Av1,
                            ..lightair_model::Encoding::default()
                        });
                    }
                    if let Some(server) = v["server"].as_str() {
                        d.server = server.into();
                    }
                    if let Some(b) = v.get("backup") {
                        d.options.backup = Some(lightair_model::Backup {
                            server: b["server"].as_str().unwrap_or_default().into(),
                            after_s: b["after_s"].as_u64().unwrap_or(10) as u32,
                            go_back: b["go_back"].as_bool().unwrap_or(true),
                        });
                        let _ = crate::secrets::set_backup_key(d.id, b["key"].as_str().unwrap_or_default());
                    }
                    if let Some(l) = v.get("srt_listen") {
                        d.options.srt_listen = Some(lightair_model::SrtListen {
                            port: l["port"].as_u64().unwrap_or(9000) as u16,
                            latency_ms: l["latency_ms"].as_u64().unwrap_or(250) as u32,
                        });
                        d.server = format!("srt://0.0.0.0:{}", d.options.srt_listen.map_or(9000, |l| l.port));
                        let _ = crate::secrets::set_srt_passphrase(d.id, l["passphrase"].as_str().unwrap_or_default());
                    }
                    self.exec(Command::UpdateDestination { destination: d }, cx);
                    tracing::info!("CHECK dest-extras applied");
                }
            }
            // the soak destination's editor open
            "dest-open" => {
                if let Some(id) = workspace.outputs.destinations.iter().find(|d| d.name == "Soak").map(|d| d.id) {
                    self.outputs.update(cx, |o, cx| o.open_edit(id, window, cx));
                }
            }
            "soak-record-folder" => {
                let mut settings = workspace.outputs.recording.clone();
                settings.folder = Some(PathBuf::from(rest.trim()));
                let set = self.studio.update(cx, |s, cx| s.execute(Command::SetRecordingSettings { settings }, cx).is_ok());
                tracing::info!(set, "CHECK soak-record-folder");
            }
            // `recording-settings {"split_gb":0.05,"record_while_live":true}`: Settings › Recording
            // fields changed from JSON
            "recording-settings" => {
                let mut value = serde_json::to_value(&workspace.outputs.recording).unwrap_or_default();
                for (k, v) in serde_json::from_str::<serde_json::Value>(rest).ok().iter().flat_map(|p| p.as_object()).flatten() {
                    value[k] = v.clone();
                }
                if let Ok(settings) = serde_json::from_value(value) {
                    let set = self.studio.update(cx, |s, cx| s.execute(Command::SetRecordingSettings { settings }, cx).is_ok());
                    tracing::info!(set, "CHECK recording-settings");
                }
            }
            "soak-sample" => {
                use std::io::Write as _;
                use std::sync::atomic::Ordering::Relaxed;
                let value = |method: &str, this: &mut Self, cx: &mut Context<Self>| {
                    this.remote_call(&lightair_remote::Call::new("soak", method, serde_json::json!({})), cx).unwrap_or(serde_json::Value::Null)
                };
                let line = serde_json::json!({
                    "stats": value("stats.get", self, cx),
                    "stream": value("stream.status", self, cx)["active"],
                    "record": value("record.status", self, cx)["state"],
                    "shortfalls": lightair_host::audio_host::SHORTFALLS.load(Relaxed),
                    "monitor_shortfalls": lightair_host::devices::MONITOR_SHORTFALLS.load(Relaxed),
                });
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(rest.trim()) {
                    let _ = writeln!(f, "{line}");
                }
            }
            // the program as Lightair's compositor draws it, written to a PNG: `program-shot <file>`
            "program-shot" => {
                let path = PathBuf::from(rest.trim());
                cx.spawn_in(window, async move |this, cx| {
                    let reply = Self::screenshot(this, serde_json::json!({"width": 1920}), cx).await;
                    let png = reply.ok().and_then(|r| {
                        use base64::Engine as _;
                        base64::engine::general_purpose::STANDARD.decode(r["data"].as_str()?).ok()
                    });
                    let written = png.is_some_and(|png| std::fs::write(&path, png).is_ok());
                    tracing::info!(path = %path.display(), written, "CHECK program-shot");
                })
                .detach();
            }
            "grants" => {
                for i in crate::packages::installed().iter().filter(|i| i.id().as_str() == rest.trim()) {
                    tracing::info!(id = %rest.trim(), granted = ?crate::packages::granted_permissions(i), optional = ?crate::grants::optional_granted(rest.trim()), "CHECK grants");
                }
            }
            "piair-call" => {
                let (method, params) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let params = serde_json::from_str(params).unwrap_or(serde_json::json!({}));
                // off the UI thread, as PiAir's own calls arrive (some wait for the window)
                let (host, method) = (self.piair.clone(), method.to_string());
                std::thread::spawn(move || {
                    let result = host.answer(&method, params);
                    tracing::info!(method, ?result, "CHECK piair-call");
                });
            }
            "install" => {
                crate::catalogs::request_install(rest, None, None);
                // a window in the background may not draw: handle the link now
                self.handle_links(window, cx);
            }
            "add-avatar" => {
                let id = self.avatar_library.for_file(std::path::Path::new(rest));
                self.avatar_library.save();
                self.use_avatar(id, None, cx);
            }
            // the Editor shown; files added to its project ("editor-add <paths…>")
            "editor" => self.show_place(super::Place::Editor, cx),
            "editor-tracks" => self.editor.update(cx, |e, cx| e.check_tracks(rest.trim().parse().unwrap_or(0.0), cx)),
            "live" => self.show_place(super::Place::Live, cx),
            // the picked clips copied, or pasted at a time (ms): `editor-clipboard copy`, `… paste 4000`
            "editor-clipboard" => {
                let (what, at) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                self.editor.update(cx, |e, cx| if what == "copy" { e.copy_picked(cx) } else { e.paste_at(at.parse().ok(), cx) });
            }
            // the dock of the place on screen: a layout, Window › a panel, a panel floated or
            // closed, the canvas in its own window, every dock and the Window menu logged
            "layout" => self.switch_mode(rest, window, cx),
            "reset-layout" => self.reset_layout(window, cx),
            "window" => self.show_panel(rest, cx),
            // Studio mode on or off, and the Scopes panel opened on the Program or the Preview
            "studio-mode" => self.set_cue_scenes(rest != "off", cx),
            "scopes" => self.open_scopes(if rest == "preview" { super::scopes_panel::Source::Preview } else { super::scopes_panel::Source::Program }, cx),
            "float" | "close-panel" => {
                if let Some(id) = self
                    .main_dock()
                    .and_then(|a| a.read(cx).panel_views().into_iter().find(|p| p.panel_name(cx) == rest))
                    .map(|p| p.panel_id(cx))
                {
                    if cmd == "float" {
                        self.float_panel(id, None, cx);
                    } else {
                        self.close_panel(id, cx);
                    }
                }
            }
            // a floating panel back in the main window's dock (so it draws with the window)
            "dock" => {
                if let Some(view) = self.panel_named(rest, cx) {
                    let id = view.panel_id(cx);
                    self.dock_home(id, cx);
                }
            }
            "canvas-display" => self.editor_canvas_elsewhere(cx),
            // a vertical canvas added beside the landscape one, side by side
            "add-vertical" => self.add_vertical(cx),
            // Add destination at a platform's details; then its Sign in, as the dialog's button does
            "dest" => match crate::platforms::by_id(rest.trim()) {
                Some(p) => self.outputs.update(cx, |o, cx| o.choose(p, window, cx)),
                None => self.outputs.update(cx, |o, cx| o.open_picker(window, cx)),
            },
            "dest-sign-in" => self.outputs.update(cx, |o, cx| o.sign_in_here(cx)),
            // a Kick destination (or `twitch`'s) added and its sheet open; then the sheet scrolled
            // down by px
            "dest-edit" => {
                let twitch = rest.trim() == "twitch";
                let destination = lightair_model::Destination {
                    id: lightair_model::Id::new(),
                    name: if twitch { "Twitch" } else { "Kick" }.into(),
                    server: if twitch { "auto:twitch".into() } else { crate::keys::KICK_INGEST.into() },
                    enabled: true,
                    canvas: None,
                    platform: Some(if twitch { "twitch" } else { "kick" }.into()),
                    encoding: None,
                    audio_mix: None,
                    vod_mix: None,
                    chat: None,
                    options: Default::default(),
                };
                let id = destination.id;
                self.exec(Command::AddDestination { destination }, cx);
                self.outputs.update(cx, |o, cx| o.open_edit(id, window, cx));
            }
            // the open sheet's own quality with Advanced open (`cqp`, `vbr`, or the defaults)
            "dest-advanced" => self.outputs.update(cx, |o, cx| o.check_advanced(rest.trim(), cx)),
            "dest-scroll" => {
                if let Ok(px_) = rest.trim().parse::<f32>() {
                    self.outputs.update(cx, |o, cx| o.scroll_dialog(px_, cx));
                }
            }
            // a panel's tab picked in the main window's dock (the window isn't brought forward)
            // the Stream panel: a platform's card open (or `presets`: the presets' list)
            "stream" => self.stream.update(cx, |s, cx| s.check_open(rest.trim(), cx)),
            "select-panel" => {
                if let Some(area) = self.main_dock() {
                    let id = area
                        .read(cx)
                        .panel_views()
                        .into_iter()
                        .find(|p| p.panel_name(cx) == rest)
                        .map(|p| p.panel_id(cx));
                    if let Some(id) = id {
                        area.update(cx, |a, cx| a.select_panel(id, window, cx));
                    }
                }
            }
            "dock-log" => self.log_docks(cx),
            "window-menu" => {
                for menu in cx.get_menus().unwrap_or_default() {
                    if !matches!(menu.name.as_ref(), "Lightair" | "File" | "Edit" | "Help") {
                        let items: Vec<String> = menu
                            .items
                            .iter()
                            .map(|i| match i {
                                gpui_kit::OwnedMenuItem::Action { name, checked, .. } => {
                                    format!("{}{name}", if *checked { "✓ " } else { "" })
                                }
                                gpui_kit::OwnedMenuItem::Separator => "—".into(),
                                gpui_kit::OwnedMenuItem::Submenu(m) => format!("{} ›", m.name),
                                _ => "?".into(),
                            })
                            .collect();
                        tracing::info!(menu = %menu.name, items = %items.join(" | "), "CHECK menu");
                    }
                }
            }
            // a canvas: "canvas 1080x1920" (empty), "canvas 1080x1920 copy", "canvas show 1"
            "canvas" => {
                let mut words = rest.split_whitespace();
                let first = words.next().unwrap_or_default();
                let size = first.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                let show = if first == "show" { words.next().and_then(|n| n.parse().ok()) } else { None };
                if size.is_none() && show.is_none() && first != "safe" {
                    return;
                }
                let copy = words.next() == Some("copy");
                self.editor.update(cx, |e, cx| e.check_canvas(size, copy, show, cx));
            }
            // the pointer moved in the window with no button held ("mouse-move 600,500>700,500",
            // in points, from the first place to the second in 12 steps; one place: just there)
            "mouse-move" => {
                let nums: Vec<f32> = rest.split([',', '>']).filter_map(|n| n.trim().parse().ok()).collect();
                let (x0, y0, x1, y1) = match nums[..] {
                    [x, y] => (x, y, x, y),
                    [x0, y0, x1, y1] => (x0, y0, x1, y1),
                    _ => return,
                };
                cx.spawn_in(window, async move |_, cx| {
                    let executor = cx.background_executor().clone();
                    for i in 0..=12 {
                        let t = i as f32 / 12.;
                        let position = point(px(x0 + (x1 - x0) * t), px(y0 + (y1 - y0) * t));
                        let e = PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers: Modifiers::default() });
                        let _ = cx.update(|window, cx| window.dispatch_event(e, cx));
                        executor.timer(Duration::from_millis(25)).await;
                    }
                })
                .detach();
            }
            // the wheel turned at a place, a step a frame: `wheel 600,500 -40 60 [cmd|alt|shift]`
            // (the point, points a step, steps)
            "wheel" => {
                let words: Vec<&str> = rest.split_whitespace().collect();
                let at = words.first().and_then(|w| w.split_once(',')).and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?)));
                let (Some((x, y)), Some(step)) = (at, words.get(1).and_then(|n| n.parse::<f32>().ok())) else { return };
                let steps = words.get(2).and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
                let held = words.get(3).copied().unwrap_or_default();
                let modifiers = Modifiers { platform: held == "cmd", alt: held == "alt", shift: held == "shift", ..Modifiers::default() };
                cx.spawn_in(window, async move |_, cx| {
                    let executor = cx.background_executor().clone();
                    for _ in 0..steps {
                        let e = PlatformInput::Scroll(ScrollEvent {
                            position: point(px(x), px(y)),
                            delta: ScrollDelta::Pixels(point(px(0.), px(step))),
                            modifiers,
                            ..Default::default()
                        });
                        let _ = cx.update(|window, cx| window.dispatch_event(e, cx));
                        executor.timer(Duration::from_millis(16)).await;
                    }
                })
                .detach();
            }
            // a double-click in the window, in points: `double-click 600,300`
            "double-click" => {
                let nums: Vec<f32> = rest.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                let [x, y] = nums[..] else { return };
                let (position, button, modifiers) = (point(px(x), px(y)), MouseButton::Left, Modifiers::default());
                cx.spawn_in(window, async move |_, cx| {
                    for click_count in [1, 2] {
                        let down = PlatformInput::MouseDown(MouseDownEvent { button, position, modifiers, click_count, first_mouse: false });
                        let up = PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count });
                        for e in [down, up] {
                            let _ = cx.update(|window, cx| window.dispatch_event(e, cx));
                        }
                    }
                })
                .detach();
            }
            // the made-up pointer, clicks and keys (`LIGHTAIR_TEST_INPUT`), in display points, for
            // screens that are test films (display `test:<x>,<y>,<w>x<h>`): `input move <x,y>`,
            // `input click <x,y>`, `input key <code> [modifiers]`
            #[cfg(feature = "test-hooks")]
            "input" => {
                use lightair_platform::input::{Event, scripted::send};
                let (what, at) = rest.split_once(' ').unwrap_or((rest, ""));
                let n: Vec<f32> = at.split([',', ' ']).filter_map(|n| n.trim().parse().ok()).collect();
                match (what, &n[..]) {
                    ("move", &[x, y]) => send(Event::Move { x, y }),
                    ("click", &[x, y]) => {
                        send(Event::Down { button: 0, x, y });
                        send(Event::Up { button: 0, x, y });
                    }
                    ("key", &[code, ref more @ ..]) => {
                        let (code, modifiers) = (code as u16, more.first().copied().unwrap_or(0.0) as u16);
                        send(Event::KeyDown { code, modifiers });
                        send(Event::KeyUp { code, modifiers });
                    }
                    _ => {}
                }
            }
            // Face blur's finder: `faces ok|fail|hang|unread`
            #[cfg(feature = "test-hooks")]
            "faces" => {
                let n = ["ok", "fail", "hang", "unread"].iter().position(|w| *w == rest.trim()).unwrap_or(0);
                lightair_preview::FACES_CHECK.store(n as u8, std::sync::atomic::Ordering::Relaxed);
            }
            // the program as it's composed, recorded to a file beside a raw take (which stops it), to
            // compare the two: `canvas-tap <path>`
            #[cfg(feature = "test-hooks")]
            "canvas-tap" => {
                use lightair_host::outputs::{Container, RecordingConfig, default_encoders};
                let canvas = workspace.primary_canvas().id;
                let path = std::path::PathBuf::from(rest);
                let encoders = self.studio.read(cx).engine().capabilities.encoders.clone();
                let began = self.studio.read(cx).engine().call(move |s| {
                    let mut encoders = default_encoders(&encoders, 150_000, false);
                    encoders.keyint_sec = 1;
                    let cfg = RecordingConfig {
                        canvas,
                        path,
                        label: None,
                        split_minutes: None,
                        split_gb: None,
                        container: Container::HybridMp4,
                        encoders,
                        extra_mixes: Vec::new(),
                        sound: false,
                    };
                    s.outputs.start_recording(&cfg, Some(canvas))
                });
                tracing::info!(?began, "CHECK canvas-tap");
            }
            // the recording (a raw take too) paused or going on, and a privacy cut on or off
            "record-pause" => self.studio.update(cx, |s, cx| s.pause_recording(cx)),
            "privacy" => self.set_privacy(rest == "on", cx),
            // a mouse drag in the window ("mouse-drag 600,500>700,500", in points; "alt" after: with ⌥)
            "mouse-drag" => {
                // (then "alt" for ⌥ held, "right" for the right button)
                let (coords, mode) = rest.split_once(' ').map_or((rest, ""), |(c, m)| (c, m.trim()));
                let (alt, button) =
                    (mode == "alt", if mode == "right" { MouseButton::Right } else { MouseButton::Left });
                let nums: Vec<f32> = coords.split([',', '>']).filter_map(|n| n.trim().parse().ok()).collect();
                if let [x0, y0, x1, y1] = nums[..] {
                    let modifiers = Modifiers { alt, ..Modifiers::default() };
                    cx.spawn_in(window, async move |_, cx| {
                        let executor = cx.background_executor().clone();
                        let at = |x: f32, y: f32| point(px(x), px(y));
                        let send = |cx: &mut AsyncWindowContext, e: PlatformInput| {
                            let _ = cx.update(|window, cx| window.dispatch_event(e, cx));
                        };
                        send(
                            cx,
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: at(x0, y0),
                                pressed_button: None,
                                modifiers,
                            }),
                        );
                        send(
                            cx,
                            PlatformInput::MouseDown(MouseDownEvent {
                                button,
                                position: at(x0, y0),
                                modifiers,
                                click_count: 1,
                                first_mouse: false,
                            }),
                        );
                        for i in 1..=12 {
                            let t = i as f32 / 12.;
                            send(
                                cx,
                                PlatformInput::MouseMove(MouseMoveEvent {
                                    position: at(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t),
                                    pressed_button: Some(button),
                                    modifiers,
                                }),
                            );
                            executor.timer(Duration::from_millis(25)).await;
                        }
                        send(
                            cx,
                            PlatformInput::MouseUp(MouseUpEvent {
                                button,
                                position: at(x1, y1),
                                modifiers,
                                click_count: 1,
                            }),
                        );
                    })
                    .detach();
                }
            }
            "export-all" => self.editor.update(cx, |e, cx| e.check_export_all(rest.trim(), cx)),
            // the Export sheet open (its YouTube section: editor/publish)
            // the Editor's mixer asking for an effect for its nth strip (the add card): `editor-fx-add <n>`
            "editor-fx-add" => self.editor.update(cx, |e, cx| e.check_fx_add(rest, cx)),
            // a plugin effect's own window: `editor-plugin-window <track> <n>`
            "editor-plugin-window" => self.editor.update(cx, |e, cx| e.check_plugin_window(rest, cx)),
            // an effect's card in the Editor's mixer: `editor-fx-card <track> <n>`
            "editor-fx-card" => self.editor.update(cx, |e, cx| e.check_fx_card(rest, cx)),
            // the Export sheet open, on a preset by its number when one is given (editor/publish)
            "editor-export" => {
                self.show_place(super::Place::Editor, cx);
                let preset = rest.trim().parse().ok();
                self.editor.update(cx, |e, cx| e.hook_export(preset, cx));
            }
            // every sheet over the Editor closed
            "editor-close-sheets" => self.editor.update(cx, |e, cx| e.check_close_sheets(cx)),
            // the Voice-over sheet: `open <script>`, `add` (editor/voice_text)
            "editor-voice" => self.editor.update(cx, |e, cx| e.check_voice_text(rest.trim(), window, cx)),
            // the Transcript panel's engine: local, elevenlabs, groq or openai (editor/connections)
            "editor-engine" => self.editor.update(cx, |e, cx| e.check_engine(rest.trim(), cx)),
            // the Dub sheet: `open es id`, `go`, `language es|original` (editor/dubbing)
            "editor-dub" => self.editor.update(cx, |e, cx| e.check_dub(rest.trim(), cx)),
            // a speaker marked as you, a word retyped: `me 0`, `word <clip> <n> <text>` (editor/fix_word)
            "editor-fix" => self.editor.update(cx, |e, cx| e.check_fix(rest.trim(), cx)),
            // a speaker renamed, the Connect… entry: `rename 0 Bregas`, `connect` (editor/connections)
            "editor-speaker" => self.editor.update(cx, |e, cx| e.check_speaker(rest.trim(), window, cx)),
            // the YouTube thumbnail a file, as the File… tile's picker gives it (editor/publish)
            "editor-yt-thumb" => self.editor.update(cx, |e, cx| e.check_youtube_thumb(rest.trim(), cx)),
            "settings-editor" => self.open_settings(super::settings::Page::Editor, cx),
            "settings-general" => self.open_settings(super::settings::Page::General, cx),
            "settings-recording" => self.open_settings(super::settings::Page::Recording, cx),
            "settings-streaming" => self.open_settings(super::settings::Page::Streaming, cx),
            "settings-remote" => self.open_settings(super::settings::Page::Remote, cx),
            "settings-permissions" => self.open_settings(super::settings::Page::Permissions, cx),
            // Settings' search holding this text (empty: cleared), as typing it does
            "settings-search" => {
                let text = rest.trim().to_string();
                self.settings_search.update(cx, |s, cx| s.set_value(text, window, cx));
                self.settings_search_changed(window, cx);
            }
            // Settings › Canvases with the nth canvas's editor open (its Colour section): `canvas-edit [n]`
            "canvas-edit" => {
                let n = rest.trim().parse::<usize>().unwrap_or(0);
                self.go_to_settings_page(super::settings::Page::Canvases, window, cx);
                let id = self.studio.read(cx).workspace().canvases.get(n).map(|c| c.id);
                if let Some(id) = id {
                    self.edit_canvas(id, window, cx);
                }
            }
            // Settings at this page (General, Audio…), a search left as it is
            "settings-page" => {
                let want = rest.trim().to_ascii_lowercase();
                if let Some(p) = super::settings::page_named(&want) {
                    self.go_to_settings_page(p, window, cx);
                }
            }
            // Settings › Streaming's DNS choice, as its chips set it
            "dns" => {
                let dns = match rest.trim() {
                    "cloudflare" => lightair_model::Dns::Cloudflare,
                    "google" => lightair_model::Dns::Google,
                    "quad9" => lightair_model::Dns::Quad9,
                    "mullvad" => lightair_model::Dns::Mullvad,
                    "custom" => lightair_model::Dns::Custom(String::new()),
                    _ => lightair_model::Dns::System,
                };
                self.set_dns(dns, window, cx);
            }
            // the app's language for this run (the preferences keep their choice): `language
            // <system|tag>`; the Help menu's items logged in it
            "language" => {
                let language = super::app_menu::set_language(rest.trim(), cx);
                // after the menus are made again (deferred too)
                cx.defer(move |cx| {
                    let help = cx.get_menus().unwrap_or_default().into_iter().find(|m| m.name.as_ref() == "Help");
                    let items: Vec<String> = help
                        .into_iter()
                        .flat_map(|m| m.items)
                        .filter_map(|i| match i {
                            gpui_kit::OwnedMenuItem::Action { name, .. } => Some(name.to_string()),
                            _ => None,
                        })
                        .collect();
                    tracing::info!(%language, help = %items.join(" | "), "CHECK language");
                });
            }
            // for this run only: the preferences keep their choice
            "appearance" => {
                use crate::prefs::Appearance;
                let a = match rest.trim() {
                    "light" => Appearance::Light,
                    "dark" => Appearance::Dark,
                    _ => Appearance::System,
                };
                crate::ui::set_appearance(a, cx);
            }
            "editor-scroll" => {
                let y = rest.trim().parse::<f32>().unwrap_or(0.0);
                self.editor.update(cx, |e, cx| e.check_scroll(y, cx));
            }
            // Copy to another shape: its sheet open on the canvas shown at `WxH` (`editor-reframe
            // 1080x1920`), Copy pressed (`editor-reframe copy`), or the nth clip picked with
            // where its following stands logged (`editor-reframe clip 0`)
            "editor-reframe" => {
                let (what, n) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                match what {
                    "copy" => self.editor.update(cx, |e, cx| e.check_reframe_copy(cx)),
                    "clip" => self.editor.update(cx, |e, cx| e.check_reframe_state(n.trim().parse().unwrap_or(0), cx)),
                    size => {
                        if let Some(size) = size.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))) {
                            self.editor.update(cx, |e, cx| e.check_reframe(size, cx));
                        }
                    }
                }
            }
            // the Looks panel showing one kind: `editor-kind <effects|transitions|filters|…>`
            "editor-kind" => self.editor.update(cx, |e, cx| e.check_kind(rest.trim(), cx)),
            // the picked text clip's words typed on the canvas, as a double-click on them starts
            "editor-canvas-text" => self.editor.update(cx, |e, cx| e.check_canvas_text(window, cx)),
            // the first text clip picked, its font picker open (`open`), or a font put on it by name
            "editor-font" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_font(&what, window, cx));
            }
            // a frame on the first video clip: `editor-frame <Phone|Laptop|Browser window|…|off> [dark]`
            "editor-frame" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_frame(&what, cx));
            }
            // the canvas inspector's backgrounds: `editor-bg <more|edit|close|preset name>`
            "editor-bg" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_backgrounds(&what, window, cx));
            }
            // markers made and their popover open: `editor-marker <add|open|close>`
            "editor-marker" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_marker(&what, window, cx));
            }
            // Detect Scenes' popover: `editor-scenes <open|sens n|detect|as-cuts|apply|close>`
            "editor-scenes" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_scenes(&what, cx));
            }
            // the Media panel and player (`editor-media <list|grid|pick n|rate n|reject|min n|quality q|drops n|chip|play|stop>`, `proxies|collect|versions …`)
            "editor-look" => self.editor.update(cx, |e, cx| e.check_look(rest.trim(), cx)),
            "editor-media" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_media(&what, cx));
            }
            // the Transcript panel: `editor-transcript <search text|fillers|pauses|mark|cut-marked>`
            "editor-transcript" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_transcript(&what, window, cx));
            }
            // Make Multicam Clip's sheet over every video clip
            "editor-multicam" => {
                let what = rest.trim().to_string();
                self.editor.update(cx, |e, cx| e.check_multicam(&what, cx));
            }
            "editor-pick" => {
                let (n, tab) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                self.editor.update(cx, |e, cx| e.check_pick(n.parse().unwrap_or(0), tab, cx));
            }
            // a Library item added to the Editor's project, as the Library's Edit does
            "editor-item" => {
                self.show_place(super::Place::Editor, cx);
                if let Ok(id) = serde_json::from_value::<Id>(rest.trim().into()) {
                    self.editor.update(cx, |e, cx| e.add_item(id, cx));
                }
            }
            // the compositions' screens put in a state to look at (editor/comp_ui `check_comp`)
            "editor-comp" => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.check_comp(rest, cx));
            }
            // Relink media's sheet open, looking in a folder when one is given
            "editor-relink" => {
                self.show_place(super::Place::Editor, cx);
                let folder = Some(rest.trim()).filter(|f| !f.is_empty()).map(PathBuf::from);
                self.editor.update(cx, |e, cx| e.check_relink(folder, cx));
            }
            "editor-add" => {
                self.show_place(super::Place::Editor, cx);
                let paths = rest.split_whitespace().map(PathBuf::from).collect();
                self.editor.update(cx, |e, cx| e.add_files(paths, cx));
            }
            "select" => {
                let id = self.object_named(rest, cx);
                self.select_object(id, cx);
            }
            // the selected object's handles in window points, its layout and its source's size
            "handles" => self.log_handles(cx),
            // the Library, playing a file in its player: `library-play <path>`
            "library-play" => {
                self.show_place(super::Place::Library, cx);
                let path = std::path::PathBuf::from(rest.trim());
                self.library.update(cx, |l, cx| l.play_file(path, "Check", cx));
            }
            // the Library playing a Studio take's folder as composed: `library-take <folder>`
            "library-take" => {
                self.show_place(super::Place::Library, cx);
                let folder = std::path::PathBuf::from(rest.trim());
                let files: Vec<lightair_store::recordings::File> = std::fs::read_dir(&folder)
                    .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_file()).map(lightair_store::recordings::File::new).collect())
                    .unwrap_or_default();
                let item = lightair_store::recordings::Item::new(lightair_store::recordings::Kind::StudioTake, "Check take", files, 0);
                self.library.update(cx, |l, cx| l.play_take(item, None, cx));
            }
            "library" => {
                let source = selected_source();
                self.open_avatar_library(source, window, cx);
            }
            "close" => {
                self.library_sheet = None;
                self.anchor_sheet = None;
                self.settings_open = false;
                self.close_setup(false, cx);
            }
            "keys-open" => self.expression_keys_open = true,
            "cohost-window" => {
                use crate::piair::view::Page;
                let page = match rest {
                    "talk" => Page::Talk,
                    "voice" => Page::Voice,
                    "hearing" => Page::Hearing,
                    "persona" => Page::Persona,
                    "behaviour" => Page::Behaviour,
                    _ => Page::Brain,
                };
                self.cohost_window.update(cx, |w, cx| w.open(page, window, cx));
            }
            // a recording with Raw on started, or the one running stopped; Record's button; its menu; Raw
            // on or off; and the Toggle zoom key, as its global shortcut does
            "studio-take" => self.record_raw_check(cx),
            "record" => self.record_click(cx),
            "record-menu" => self.toggle_record_menu(cx),
            // the last clip saved, played on air
            "replay" => self.studio.update(cx, |s, cx| s.replay_last_clip(cx)),
            // the Guest sources as if a guest were on the call: a moving picture and a tone
            #[cfg(feature = "test-hooks")]
            "guests-made" => {
                let ws = self.studio.read(cx).workspace().clone();
                for s in ws.sources.values().filter(|s| s.kind == lightair_host::guests::KIND) {
                    lightair_host::guests::made_up(s.id);
                }
            }
            "raw" => self.set_raw(rest.trim() == "on", cx),
            // the Library's newest recording: `library-newest play|editor|trash` (anything else: the
            // Trash's question away)
            "library-newest" => {
                self.show_place(super::Place::Library, cx);
                self.library.update(cx, |l, cx| l.check_newest(rest.trim(), cx));
            }
            // the Library's search holding this text (empty: cleared), as typing it does
            "library-search" => self.library.update(cx, |l, cx| l.check_search(rest.trim(), window, cx)),
            // quitting while live or recording: the ⌘Q question, and its two answers
            "quit-request" => self.open_quit_sheet(cx),
            "quit-keep" => self.quit_sheet_answer(false, cx),
            "quit-stop" => self.quit_sheet_answer(true, cx),
            "follow-zoom" => {
                let on = lightair_host::pointer::toggle_follow();
                tracing::info!(on, "CHECK follow-zoom");
            }
            "press" => {
                // (sent from outside this update: the window's key handlers update this view)
                if let Ok(k) = Keystroke::parse(Box::leak(rest.to_string().into_boxed_str())) {
                    cx.spawn_in(window, async move |_, cx| {
                        let _ = cx.update(|window, cx| window.dispatch_keystroke(k, cx));
                    })
                    .detach();
                }
            }
            "capture-key" => {
                if let Some(source) = selected_source() {
                    self.expression_keys_open = true;
                    self.expression_capture = Some((source, rest.to_string()));
                    window.focus(&self.focus, cx);
                }
            }
            "expression" => {
                if let Ok(i) = rest.parse::<u16>() {
                    self.global_action(crate::shortcuts::GlobalAction::Expression(i), window, cx);
                }
            }
            "set" => {
                if let (Some(source), Ok(patch)) = (selected_source(), serde_json::from_str::<serde_json::Value>(rest))
                    && let Some(i) = workspace.sources.get(&source)
                {
                    let mut settings = i.settings.clone();
                    for (k, v) in patch.as_object().into_iter().flatten() {
                        settings[k] = v.clone();
                    }
                    self.exec(Command::SetSourceSettings { source, settings }, cx);
                }
            }
            "anchor-sheet" | "accessory" | "pin" => {
                // the avatar: the selected one, or the selected object's parent
                let studio = self.studio.read(cx);
                let Some(scene) = studio.selected_scene else { return };
                let sc = workspace.scene(scene).cloned();
                let sel = studio.selected_object;
                let Some(sc) = sc else { return };
                let is_avatar = |o: Id| {
                    sc.object(o)
                        .and_then(|o| o.source)
                        .and_then(|s| workspace.sources.get(&s))
                        .is_some_and(|i| i.kind == super::avatar_props::KIND)
                };
                let (avatar_object, object) = match sel {
                    Some(o) if is_avatar(o) => (o, None),
                    Some(o) => match sc.object(o).and_then(|l| l.parent) {
                        Some(p) if is_avatar(p) => (p, Some(o)),
                        _ => return,
                    },
                    None => return,
                };
                let Some(avatar_source) = sc.object(avatar_object).and_then(|o| o.source) else { return };
                match cmd {
                    "anchor-sheet" => {
                        self.open_anchor_sheet(scene, avatar_object, avatar_source, object, None, window, cx)
                    }
                    "accessory" => {
                        // (the file is the part from " /": an anchor's name may have spaces)
                        let (key, file) =
                            rest.rsplit_once(" /").map(|(k, f)| (k, format!("/{f}"))).unwrap_or((rest, String::new()));
                        self.open_anchor_sheet(
                            scene,
                            avatar_object,
                            avatar_source,
                            None,
                            Some(PathBuf::from(&file)),
                            window,
                            cx,
                        );
                        self.choose_anchor(Some(key.to_string()), window, cx);
                    }
                    _ => {
                        if let Some(object) = object {
                            self.open_anchor_sheet(scene, avatar_object, avatar_source, Some(object), None, window, cx);
                            self.choose_anchor(Some(rest.to_string()), window, cx);
                        }
                    }
                }
            }
            "drop-tree" => {
                let mut parts = rest.splitn(3, ' ');
                let (name, zone, paths) =
                    (parts.next().unwrap_or("-"), parts.next().unwrap_or("into"), parts.next().unwrap_or(""));
                let zone = match zone {
                    "above" => TreeDrop::Above,
                    "below" => TreeDrop::Below,
                    _ => TreeDrop::Into,
                };
                let target = (name != "-").then(|| self.object_named(name, cx)).flatten().map(|id| (id, zone));
                let paths: Vec<PathBuf> = paths.split('|').filter(|p| !p.is_empty()).map(PathBuf::from).collect();
                self.drop_files(&paths, DropTo::Tree(target), window, cx);
            }
            "drop-assets" => {
                let paths: Vec<PathBuf> = rest.split('|').filter(|p| !p.is_empty()).map(PathBuf::from).collect();
                if let Some(folder) = self.asset_dir(cx) {
                    self.drop_files(&paths, DropTo::Assets(folder), window, cx);
                }
            }
            "assets-open" => {
                let root = self.studio.read(cx).assets_dir();
                self.asset_folder = root.map(|r| r.join(rest)).filter(|_| !rest.is_empty());
                self.refresh_assets();
            }
            "save-scene" => {
                if let Some(scene) = self.studio.read(cx).selected_scene {
                    self.save_scene_asset(scene, cx);
                }
            }
            "undo" => self.studio.update(cx, |s, cx| s.undo(cx)),
            "scroll" => {
                if let Ok(px_) = rest.parse::<f32>() {
                    self.inspector_scroll.set_offset(point(px(0.), px(-px_)));
                }
            }
            // the open panel, for a look (what's chosen goes nowhere)
            "picker" => {
                let choose = if rest == "accessory" { crate::file_pick::ACCESSORY } else { crate::file_pick::AVATAR };
                let picked = crate::file_pick::pick(choose, cx);
                cx.spawn(async move |_, _| {
                    let path = picked.await.ok().flatten();
                    tracing::info!(?path, "CHECK picker answered");
                })
                .detach();
            }
            // an avatar's Shape ("shape 1080 1920"), and Check tracking
            "shape" => {
                let mut n = rest.split(' ').filter_map(|v| v.parse::<u32>().ok());
                if let (Some(source), Some(w), Some(h)) = (selected_source(), n.next(), n.next()) {
                    self.set_avatar_shape(source, (w, h), cx);
                }
            }
            "check-tracking" => {
                if let Some(source) = selected_source() {
                    self.check_tracking(source, true, cx);
                }
            }
            // the PNGtuber editor: new, with a folder's pictures ("png-new <folder>"), or a file's
            "png-new" => {
                let source = selected_source()
                    .filter(|s| workspace.sources.get(s).is_some_and(|i| i.kind == super::avatar_props::KIND));
                self.open_png_editor_with(None, vec![PathBuf::from(rest)], source, cx);
            }
            "png" => crate::pngtuber_editor::check(rest, cx),
            // a PNGtuber's push to talk: "ptt-keys" waits for its keys; "ptt on" / "ptt off"
            "ptt-keys" => {
                self.push_to_talk_capture = selected_source();
                window.focus(&self.focus, cx);
            }
            "ptt" => {
                if let Some(source) = selected_source() {
                    self.push_to_talk(source, rest == "on", cx);
                }
            }
            "png-edit" => {
                let source = selected_source()
                    .filter(|s| workspace.sources.get(s).is_some_and(|i| i.kind == super::avatar_props::KIND));
                self.open_png_editor(Some(PathBuf::from(rest)), source, cx);
            }
            "popout" => {
                if let Some(panel) = self.docked_panel(rest, cx) {
                    self.pop_out(panel, window, cx);
                }
            }
            "settings-shortcuts" => self.open_settings(super::settings::Page::Shortcuts, cx),
            "settings-voices" => self.open_settings(super::settings::Page::Voices, cx),
            // AI streamer mode's whole policy, as JSON (mode, sites, scenes, games, chat_browse, chat_plays)
            "streamer-policy" => match serde_json::from_str::<crate::piair::streamer::Policy>(rest) {
                Ok(p) => self.piair.set_policy(p),
                Err(e) => tracing::warn!("CHECK streamer-policy: {e}"),
            },
            "streamer-log" => {
                for e in crate::piair::streamer::recent(20) {
                    tracing::info!(cause = %e.cause, method = %e.method, what = %e.what, allowed = e.allowed, reason = %e.reason, "CHECK action");
                }
            }
            // the full-access question as a full-access package would open it (nothing installs)
            "full-access-ask" => {
                let (tx, _rx) = futures_channel::oneshot::channel::<bool>();
                self.ask_full_access(
                    "Give \u{201c}Stage Lights Pro\u{201d} full access?".into(),
                    "This plugin runs like any app you install: it can read your files, use the network and your devices. Lightair can't limit or watch what it does.\n\nIt isn't checked by Lightair.".into(),
                    tx,
                    cx,
                );
            }
            // says text on the Voice track (made when it's missing), with the default voice
            "say" => self.say_on_voice_track(rest, None, cx),
            // a made-up chat event (follow, sub, paid, cheer, raid, message), as widgets.test sends
            "test-event" => {
                if let Some(w) = &self.studio.read(cx).widgets {
                    w.test(rest, "twitch");
                }
            }
            // what widgets are fed, from a file: `[[ms, "chat", <event>], [ms, "data", <key>, <value>],
            // [ms, "button", <widget id>, <name>]]`, each at its time from now
            "feed-script" => {
                let (chat, widgets) = (self.studio.read(cx).chat.clone(), self.studio.read(cx).widgets.clone());
                let steps: Vec<serde_json::Value> =
                    std::fs::read(rest).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                std::thread::spawn(move || {
                    let from = std::time::Instant::now();
                    for s in steps {
                        let at = Duration::from_secs_f64(s[0].as_f64().unwrap_or(0.0) / 1000.0);
                        std::thread::sleep(at.saturating_sub(from.elapsed()));
                        let text = |i: usize| s[i].as_str().unwrap_or("").to_string();
                        match (s[1].as_str(), &widgets) {
                            (Some("chat"), _) => {
                                if let Ok(mut e) = serde_json::from_value::<lightair_live::ChatEvent>(s[2].clone()) {
                                    e.ts_ms = chrono::Utc::now().timestamp_millis();
                                    let channel = lightair_live::Channel { platform: e.platform.clone(), channel: e.channel.clone() };
                                    chat.inject(channel, e);
                                }
                            }
                            (Some("data"), Some(w)) => {
                                // (`"at": null` is now)
                                let now = format!("\"at\":{}", chrono::Utc::now().timestamp_millis());
                                let value = s[3].to_string().replace("\"at\":null", &now);
                                w.set_data(&text(2), serde_json::from_str(&value).unwrap_or_default());
                            }
                            (Some("button"), Some(w)) => w.button(&text(2), &text(3)),
                            _ => {}
                        }
                    }
                    tracing::info!("CHECK feed-script over");
                });
            }
            // Add › Scene: the scene called `rest` shown inside the selected scene
            "nest-scene" => {
                if let Some(id) = workspace.scenes.iter().find(|s| s.name == rest).map(|s| s.id) {
                    self.add_scene_source(id, window, cx);
                }
            }
            // Add › Network stream: its sheet open with an address typed (`network-sheet [address]`),
            // or the stream added from it (`network-add <address>`)
            "network-sheet" | "network-add" => {
                self.open_network_sheet(None, window, cx);
                if let Some(input) = self.add_object.as_ref().map(|a| a.net_url.clone()) {
                    input.update(cx, |i, cx| i.set_value(rest.to_string(), window, cx));
                }
                if cmd == "network-add" {
                    self.add_network_stream(window, cx);
                }
            }
            // a widget added and selected, Source and Transform folded so its settings show
            "add-widget" => {
                self.add_widget(rest, None, window, cx);
                self.collapsed.borrow_mut().extend(["Source", "Transform"]);
            }
            // a package's widget from its folder (unpacked), added and selected
            "add-package-widget" => match lightair_widgets::from_package(std::path::Path::new(rest)) {
                Ok(instance) => {
                    let (w, h) = crate::packages::widget_size(std::path::Path::new(rest)).unwrap_or((800, 600));
                    let settings = serde_json::json!({"url": instance.address(), "width": w, "height": h, "fps": 30, "widget": instance});
                    self.add_placed_object("Package widget", lightair_host::web::KIND, settings, (w as f32, h as f32), (0.5, 0.5), true, cx);
                    self.collapsed.borrow_mut().extend(["Source", "Transform"]);
                }
                Err(e) => tracing::info!(%e, "CHECK add-package-widget"),
            },
            // the selected widget: a test sent to it alone (as its Inspector's), or its placeholder
            "widget-test" | "widget-placeholder" => {
                let id = selected_source()
                    .and_then(|s| workspace.sources.get(&s))
                    .and_then(|s| lightair_widgets::Instance::from_settings(&s.settings))
                    .map(|i| i.id);
                if let (Some(w), Some(id)) = (self.studio.read(cx).widgets.clone(), id) {
                    match cmd {
                        "widget-test" => w.test_widget(&id, rest, "twitch"),
                        _ => w.set_placeholder(&id, rest != "off"),
                    }
                    cx.notify();
                }
            }
            // logs the Voice track's loudest level now ("CHECK voice-level <dBFS>")
            "voice-level" => {
                let track = workspace.tracks.iter().find(|t| {
                    workspace.sources.get(&t.source).is_some_and(|s| s.kind == lightair_host::piair_voice::VOICE_KIND)
                });
                let level = track
                    .and_then(|t| lightair_host::meters::meters().get(t.id))
                    .map(|c| c.levels().magnitude.iter().copied().fold(f32::NEG_INFINITY, f32::max));
                tracing::info!(track = track.is_some(), ?level, "CHECK voice-level");
            }
            // packages and catalogs (shell/packages/catalog_ui.rs, `package_check`)
            c if c.starts_with("pkg-") => self.package_check(c, rest, window, cx),
            // script plugins (crate::scripts_host)
            c if c.starts_with("script") => crate::scripts_host::check(c, rest),
            // remote guests: Add › Guest, and the first guest (or the one named) admitted, its link
            // copied and logged, its state logged
            c if c.starts_with("guest-") => self.guest_check(cmd, rest, window, cx),
            _ => tracing::warn!(line, "CHECK unknown command"),
        }
        cx.notify();
    }

    /// Logs where the selected object's handles are on screen (window points), its layout on
    /// the canvas shown, and its source's pixel size as the canvas knows it, so a check can drag
    /// a handle with `mouse-drag` and read what changed.
    fn log_handles(&self, cx: &App) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let canvas = self.canvas_id(&workspace);
        let Some(scene) = studio.selected_scene.and_then(|s| workspace.scene(s)) else { return };
        let Some(object) = studio.selected_object.and_then(|o| scene.object(o)) else {
            tracing::info!("CHECK handles: nothing selected");
            return;
        };
        let (Some(frame), Some((ox, oy, s))) = (self.frame_of(scene, object, canvas), self.mapping(&workspace, canvas))
        else {
            return;
        };
        let at = |(x, y): (f32, f32)| format!("{:.0},{:.0}", ox + x * s, oy + y * s);
        let corners: Vec<String> = CORNERS.iter().map(|c| format!("{c:?}={}", at(geo::corner(&frame, *c)))).collect();
        let (_, edges) = geo::crop_handles(&frame);
        let edges: Vec<String> = edges.iter().map(|(e, p)| format!("{e:?}={}", at(*p))).collect();
        let size = object.source.and_then(|i| self.sizes.borrow().1.get(&i).copied());
        let kind = object.source.and_then(|i| workspace.sources.get(&i)).map(|i| i.kind.clone()).unwrap_or_default();
        tracing::info!(
            object = %object.name,
            %kind,
            centre = %at(geo::centre(&frame)),
            corners = %corners.join(" "),
            edges = %edges.join(" "),
            rotate = %at(geo::rotate_handle(&frame, ROTATE_OFFSET / s)),
            tilt = %at(geo::tilt_handle(&frame, ROTATE_OFFSET / s)),
            ?size,
            layout = ?object.layouts.get(&canvas),
            "CHECK handles"
        );
    }
}

/// Puts `window` in front of the other apps' windows without making Lightair the active app, or
/// back behind them (macOS; a window that's covered isn't drawn).
#[cfg(target_os = "macos")]
fn order_window(window: &Window, front: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let view = h.ns_view.as_ptr() as *mut AnyObject;
    unsafe {
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return;
        }
        if front {
            let _: () = msg_send![ns_window, orderFrontRegardless];
        } else {
            let _: () = msg_send![ns_window, orderBack: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn order_window(_: &Window, _: bool) {}

/// Minimises the window to the Dock, or brings it back.
#[cfg(target_os = "macos")]
fn minimise_window(window: &Window, minimise: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(h) = handle.as_raw() else { return };
    let view = h.ns_view.as_ptr() as *mut AnyObject;
    unsafe {
        let ns_window: *mut AnyObject = msg_send![view, window];
        if ns_window.is_null() {
            return;
        }
        if minimise {
            let _: () = msg_send![ns_window, miniaturize: std::ptr::null::<AnyObject>()];
        } else {
            let _: () = msg_send![ns_window, deminiaturize: std::ptr::null::<AnyObject>()];
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn minimise_window(window: &Window, minimise: bool) {
    if minimise {
        window.minimize_window();
    }
}
