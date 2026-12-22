//! The Lightair application. `main.rs` only calls [`run`]: as a library, its code keeps file and
//! line in backtraces with `split-debuginfo = "off"` (an rlib carries its objects; a binary's are
//! deleted after linking).

mod activity_panel;
mod assets;
mod automations_panel;
mod avatar_library;
mod browser_import;
mod console;
mod crash;
mod native_crash;
mod safe_mode;
mod stall_watch;
mod triggers;
mod updater;
mod camera_studio;
mod cant_read;
mod chat_panel;
mod chat_send;
mod editor;
mod effect_drag;
mod encoding;
mod enhanced;
mod eyedropper;
mod file_pick;
mod frame_view;
mod geometry;
mod shortcuts;
mod library;
mod machine;
mod setup;
mod mcp_bridge;
mod mixer;
mod moments_log;
mod native_preview;
mod number_field;
mod zoom_clicks;
mod now_playing;
#[cfg(target_os = "macos")]
mod plugin_editor;
#[cfg(windows)]
#[path = "plugin_editor_win.rs"]
mod plugin_editor;
mod plugin_scan;
mod pngtuber_editor;
mod outputs_panel;
mod package_pictures;
mod packages;
mod permissions;
mod piair;
mod catalogs;
mod grants;
mod helpers_host;
mod isolation;
mod links;
mod pace;
mod permission_ask;
mod plugin_activity;
mod scripts_host;
mod platforms;
mod preflight;
mod prefs;
mod reframe;
mod rows;
mod safe_areas;
mod show_panel;
mod widget_feeds;
mod midi_map;
mod ptz;
mod quick;
mod keys;
mod l10n;
mod secrets;
mod shell;
mod sign_in;
mod slow;
mod starter;
mod storage;
mod stream_panel;
mod rec_watch;
mod studio;
mod take_stills;
#[cfg(target_os = "macos")]
mod system_effects;
#[cfg(windows)]
#[path = "system_effects_win.rs"]
mod system_effects;
mod ui;
mod voice;
mod widgets;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::*;
use lightair_host::{Engine, EngineConfig};
use lightair_preview::Preview;

use crate::shell::StudioWindow;
use crate::studio::Studio;

fn workspaces_dir() -> PathBuf {
    lightair_platform::paths::workspaces_dir()
}

/// Starts Lightair: the helper processes' entry points, then the engine, the studio and its window.
pub fn run() {
    // the watcher that writes a minidump if Lightair crashes (native_crash.rs), before anything
    // else starts in it
    if let Some(code) = native_crash::watch_main() {
        std::process::exit(code);
    }
    // Chromium's own processes, when Chromium started this program for one (Windows, where
    // lightair-web-helper.exe isn't beside it)
    #[cfg(windows)]
    if let Some(code) = lightair_web::helper_main() {
        std::process::exit(code);
    }
    // a helper process listing a VST3 bundle's effects (plugin_scan)
    if let Some(code) = plugin_scan::probe_main() {
        std::process::exit(code);
    }
    // an agent's MCP connection (stdout is its, so before logging starts)
    if let Some(code) = mcp_bridge::main_if_asked() {
        std::process::exit(code);
    }
    // Chromium's library before any other thread exists (lightair_web::preload)
    lightair_web::preload();
    // `lightair render …`: a project or a composition rendered with no window (lightair-compose)
    // (the faces the Editor's Face blur hides, found by Windows' own finder; by Apple's elsewhere)
    #[cfg(windows)]
    lightair_render::face_blur::set_finder(lightair_host::vision::find);
    if std::env::args().nth(1).as_deref() == Some("render") {
        // (its mix runs plugin effects as the app's does)
        lightair_render::plugin_host::set_loader(lightair_host::plugins::load_for_editor);
        // (its text, and the widgets drawn natively, in the app's own fonts)
        lightair_preview::set_downloaded_fonts(lightair_platform::paths::data_dir().join("cache").join("fonts").join("files"));
        lightair_preview::install_fonts();
        std::process::exit(lightair_compose::render_main(std::env::args().skip(2).collect()));
    }
    // A copy started by a test or screenshot hook stays in the background: it must never take
    // the keyboard from the app someone is typing in.
    // LIGHTAIR_BACKGROUND=1 (the benchmark) also stays behind the app in front
    let background =
        std::env::var_os("LIGHTAIR_OPEN").is_some() || std::env::var("LIGHTAIR_BACKGROUND").is_ok_and(|v| v == "1");
    // the log (stdout and a file), the crash log and how the last launch ended (crash.rs); such a
    // copy leaves the last launch's note to the one people use
    crash::start(!background);
    // safe mode (plugins off): asked for, or the question after a crash, asked before the window
    let safe_mode_question = safe_mode::decide(background);
    // the computer stays awake while any stream or recording runs
    lightair_host::awake::watch(|| {
        let outputs = lightair_host::outputs::runtime();
        outputs.any_stream_running() || outputs.any_recording_running() || quick::busy()
    });
    // how platforms' servers are looked up (Settings › Streaming: the system, or encrypted DNS),
    // before anything goes online
    lightair_live::dns::set_default(prefs::load_from(&prefs::path()).dns);
    // Chromium's profile (cookies: platforms signed in to) kept with Lightair's data
    lightair_web::set_profile_dir(lightair_platform::paths::data_dir().join("Chromium"));
    // voice isolation's models, in the data folder (Settings › Audio downloads them)
    isolation::init();
    // Plugins' refused requests and permission uses, for the notices and the activity panel.
    plugin_activity::connect();
    // Catalogs: loaded, checked now and every 6 hours, their revoked lists enforced.
    catalogs::start();
    // the chat readers that need a browser (Kick, the signed-in platforms) use Lightair's
    lightair_live::pages::set_host(Arc::new(chat_panel::HiddenPages));
    // media (the Editor, filmstrips, frames, waveforms, thumbnails) are read by Lightair's own
    // reader, lightair_render's default backend

    // the workspace: the one asked for, the one open last, or the default
    let workspace_dir = std::env::var_os("LIGHTAIR_PROJECT")
        .map(|p| std::path::absolute(&p).unwrap_or_else(|_| PathBuf::from(p)))
        .or_else(|| prefs::load_from(&prefs::path()).last_workspace.filter(|d| lightair_store::is_workspace(d)))
        .unwrap_or_else(|| workspaces_dir().join("Default.lightair"));

    // This machine's preferences: the sample rate is fixed once the engine starts.
    let prefs = prefs::load_from(&prefs::path());
    let appearance = prefs.appearance;
    // the words in the language chosen (or the system's), before any are drawn
    l10n::set_language(&prefs.language);
    // the remote API's password, read while the engine starts (the API answers with the window)
    if prefs.remote.enabled && (prefs.remote.require_password || prefs.remote.lan) && std::env::var_os("LIGHTAIR_REMOTE_OFF").is_none() {
        secrets::read_remote_password_early();
    }
    prefs::LOUDNESS_TARGET.store(prefs.loudness_target, std::sync::atomic::Ordering::Relaxed);
    let sample_rate = if prefs.sample_rate == 44_100 { 44_100 } else { 48_000 };
    prefs::RUNNING_SAMPLE_RATE.store(sample_rate, std::sync::atomic::Ordering::Relaxed);
    // Windows: which interface drives the graphics card's encoder (the engine lists the encoders
    // as it starts)
    lightair_host::engine::set_media_foundation_encoders(prefs.media_foundation_encoders);
    // without it there's nothing to show: said in a system dialog, then Lightair exits
    let engine = Arc::new(Engine::start(EngineConfig { sample_rate }).unwrap_or_else(|e| crash::engine_failed(&e)));
    tracing::info!(version = engine.version, workspace = %workspace_dir.display(), "engine started");
    if let Some((name, id)) = prefs.headphones_device.clone() {
        engine.call(move |_| lightair_host::monitoring::set(&name, &id));
    }
    let monitor = prefs.low_latency_headphones.then(|| prefs.headphones_device.clone().map_or(String::new(), |(_, id)| id));
    let program = prefs.headphones_hear_program;
    let block = prefs.audio_block;
    // audio interfaces open with the buffer chosen in Settings › Audio
    lightair_host::devices::set_input_buffer(prefs.input_buffer);
    engine.call(move |s| {
        s.reconciler.set_headphones(monitor, program);
        // before the engine starts: nothing to restart
        s.reconciler.set_audio_block(block, &lightair_model::Workspace::new(""));
    });
    // iPhones and iPads by USB, among the cameras. Away from here, and once the window and the
    // show's own cameras have started: macOS answers through a helper of its own, and just after
    // Lightair quit that helper is still closing, so it made a Lightair opened again wait up to five
    // seconds for its window. (A phone's screen in the show opens as it arrives.)
    let _ = std::thread::Builder::new().name("ios-screens".into()).spawn(|| {
        std::thread::sleep(Duration::from_secs(2));
        lightair_platform::devices::allow_ios_screens();
    });
    let preview = Preview::attach();
    preview.set_rate(prefs.preview_fps);
    // Lightair's own compositor draws the program in the window
    #[cfg(any(target_os = "macos", windows))]
    if lightair_host::bridge::own() && !preview.compose_program() {
        tracing::warn!("the compositor didn't start: the program's preview stays empty");
    }

    let app = gpui_kit::application().with_assets(assets::Assets);
    // lightair:// links from the website or another app (the window handles them)
    app.on_open_urls(links::push);
    app.run(move |cx: &mut App| {
        gpui_kit::init(cx);
        // VST3 plugins are made, edited and torn down on this thread
        // (GPUI's foreground executor: the main thread on both platforms)
        let (jobs, mut queue) = futures_channel::mpsc::unbounded::<Box<dyn FnOnce() + Send>>();
        lightair_host::plugins::set_main_thread(move |job| {
            let _ = jobs.unbounded_send(job);
        });
        // the Editor's mix runs plugin effects with instances of its own from the same host
        lightair_render::plugin_host::set_loader(lightair_host::plugins::load_for_editor);
        cx.foreground_executor()
            .spawn(async move {
                use futures_util::StreamExt;
                while let Some(job) = queue.next().await {
                    job();
                }
            })
            .detach();
        frame_view::init(cx);
        // the preview under the UI shows through where the window leaves room (native_preview)
        gpui_kit::component::set_transparent_roots(native_preview::on());
        ui::motion::init(cx);
        slow::init(cx);
        ui::set_appearance(appearance, cx);
        shell::bind_keys(cx);
        shell::app_menu::bind(cx);

        // the studio and its window: at once, or once the question after a crash is answered
        // (safe_mode.rs: plugins load only after it)
        let open = move |cx: &mut App| {
            let starter: fn() -> lightair_model::Workspace = match std::env::var("LIGHTAIR_STARTER").as_deref() {
                Ok("plain") => starter::plain_workspace,
                _ => starter::starter_workspace,
            };
            // official sign-ins' tokens: the Keychain (before the studio: a destination with no chat
            // channel reads its account's, looked up as the studio opens)
            lightair_live::oauth::set_store(
                Box::new(secrets::connection_token),
                Box::new(|k, v| {
                    let _ = secrets::set_connection_token(k, v);
                }),
            );
            let studio = cx.new(|_| Studio::open(engine.clone(), workspace_dir.clone(), starter));

            // Stats at 1 Hz; journal flush and periodic compaction.
            let ticker = studio.downgrade();
            cx.spawn(async move |cx| {
                let mut ticks = 0u32;
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    ticks += 1;
                    let alive = ticker.update(cx, |s, cx| {
                        s.refresh_stats(cx);
                        s.refit_imported(cx);
                        s.run_timer_ends(cx);
                        s.refresh_plugins();
                        s.end_replays(cx);
                        s.flush();
                        if ticks.is_multiple_of(60) {
                            s.compact();
                        }
                        // the window draws only for what changed (the readout has its own redraw); the
                        // engine stopping shows its note once
                        if s.ui_changed() || crash::engine_stop_news() {
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();

            let on_quit = studio.clone();
            cx.on_app_quit(move |cx| {
                // (saved before quitting: the package writes on a thread of its own)
                // This runs inside macOS's quit Apple Event (`osascript … to quit`, Shortcuts,
                // Stream Deck): a panic here would unwind through AppKit's handler and abort
                // the app with no message, so it's logged and the quit goes on.
                // (the crash log has the panic itself)
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    on_quit.update(cx, |s, _| s.save_and_wait());
                    // the Editor's projects, written on a thread of their own
                    lightair_render::sequence::flush_saves();
                }))
                .is_err()
                {
                    tracing::error!("saving on quit failed; quitting anyway");
                }
                // a quick recording just stopped is put in the Library; the icon goes
                quick::settle();
                // a clean quit: the next launch has nothing to say about this one
                crash::quit_cleanly();
                async {}
            })
            .detach();
            // closing the main window hides it (quick/home.rs); if the system takes it away all the
            // same, Lightair quits (a panel's own window docks it again: shell/panel_window)
            let main_window: std::rc::Rc<std::cell::Cell<Option<WindowId>>> = Default::default();
            let main_id = main_window.clone();
            cx.on_window_closed(move |cx, closed| {
                if main_id.get().is_none_or(|main| main == closed) {
                    shell::quit_sheet::finish_quit(cx);
                }
            })
            .detach();

            // LIGHTAIR_STALLS=1: where the UI thread is when the window stops answering
            stall_watch::start(cx);
            // its size; a screenshot hook can ask for another ("900x700")
            let (w, h) = std::env::var("LIGHTAIR_WINDOW")
                .ok()
                .and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
                .unwrap_or((1440.0, 900.0));
            let options = WindowOptions {
                focus: !background,
                // the canvas preview is drawn under the UI, showing where the UI leaves room
                window_background: if native_preview::on() { WindowBackgroundAppearance::Transparent } else { WindowBackgroundAppearance::Opaque },
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(w), px(h)), cx))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Lightair".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(15.))),
                }),
                ..Default::default()
            };
            let preview = preview.clone();
            let studio_for_note = studio.clone();
            let (main, view) = gpui_kit::open_window(options, cx, |window, cx| {
                // the close button hides it (shell/quit_sheet.rs)
                window.on_window_should_close(cx, |_, cx| shell::quit_sheet::allow_close(cx));
                cx.new(|cx| StudioWindow::new(studio, preview, window, cx))
            })
            .expect("open window");
            tracing::info!("window open");
            shell::quit_sheet::start(&view, cx);
            quick::home::start(main, &view, &studio_for_note, cx);
            quick::start(cx);
            // the Mac shut down with something running: the recording was finished first
            if let Some(note) = shell::quit_sheet::shutdown_note() {
                studio_for_note.update(cx, |s, _| s.issue = Some(note.into()));
            }
            main_window.set(Some(main.window_id()));
            if !background {
                cx.activate(true);
            }
        };
        match safe_mode_question {
            Some(question) => safe_mode::ask(question, background, cx, open),
            None => open(cx),
        }
    });
}
