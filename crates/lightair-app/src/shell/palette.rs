//! The command palette (⌘K, docs/05-interface-shell.md): type to find any action or scene.

use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Id, Workspace, TransitionKind, TransitionSettings};

use super::StudioWindow;
use crate::ui::{self, tok};

#[derive(Clone, PartialEq, Debug)]
pub(super) enum PaletteAction {
    Scene(Id),
    Take,
    CueScenes,
    Record,
    PauseRecording,
    Marker,
    SplitRecording,
    GoLive,
    Clip,
    Replay,
    AddScene,
    AddImage,
    AddVideo,
    AddText,
    AddColour,
    AddTimer,
    AddVertical,
    AddScreenLayouts,
    StudioTake,
    ImportObs,
    Transition(TransitionKind),
    Undo,
    Redo,
    Settings,
    Setup,
    Mics,
    /// A layout by name: Edit, Live, Minimal, or one saved.
    Layout(String),
    SaveLayout,
    DeleteLayout(String),
    ResetLayout,
    /// A panel by name, as Window › its title.
    Panel(&'static str),
    /// A plugin's command: its package id and the command's id.
    Plugin(String, String),
    /// One of the Editor's commands (by id), and an Editor project opened.
    Editor(&'static str),
    EditorProject(Id),
}

pub(super) struct Entry {
    pub label: String,
    pub hint: &'static str,
    pub icon: &'static str,
    pub action: PaletteAction,
}

pub(super) struct Palette {
    input: Entity<InputState>,
    selected: usize,
    /// The saved layouts and the workspace's Editor projects, read from disk when the palette opens.
    saved_modes: Vec<String>,
    projects: Vec<lightair_render::sequence::ProjectInfo>,
    _events: Subscription,
}

/// Fuzzy match: every query character appears in order. Lower scores are better; `None` is
/// no match. Prefix and word-start matches rank first, then compact matches.
pub(super) fn score(query: &str, label: &str) -> Option<u32> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let l: Vec<char> = label.to_lowercase().chars().collect();
    let mut qi = 0;
    let (mut first, mut last, mut word_starts) = (None, 0, 0);
    for (i, c) in l.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            first.get_or_insert(i);
            last = i;
            if i == 0 || !l[i - 1].is_alphanumeric() {
                word_starts += 1;
            }
            qi += 1;
        }
    }
    if qi < q.len() {
        return None;
    }
    let first = first.unwrap_or(0) as u32;
    let spread = (last as u32 + 1).saturating_sub(first) - q.len() as u32;
    Some(first * 4 + spread * 2 + (q.len() as u32).saturating_sub(word_starts))
}

fn entries(workspace: &Workspace, cue_scenes: bool) -> Vec<Entry> {
    use PaletteAction::*;
    let mut out: Vec<Entry> = workspace
        .scenes
        .iter()
        .map(|s| Entry {
            label: s.name.clone(),
            hint: if cue_scenes { "Select scene" } else { "Go to scene" },
            icon: "layout-dashboard",
            action: Scene(s.id),
        })
        .collect();
    let fixed: &[(&str, &'static str, &'static str, PaletteAction)] = &[
        ("Take", "⌘↩", "play", Take),
        (if cue_scenes { "Cue scenes: turn off" } else { "Cue scenes" }, "", "lightair-cue", CueScenes),
        ("Start or stop recording", "", "circle", Record),
        ("Pause or resume recording", "", "pause", PauseRecording),
        ("Add marker", "⌘M", "bookmark", Marker),
        ("Continue recording in a new file", "", "split", SplitRecording),
        ("Go live", "", "radio", GoLive),
        ("Save clip", "", "scissors", Clip),
        ("Replay last clip", "", "rotate-ccw", Replay),
        ("Add scene", "", "plus", AddScene),
        ("Add image object", "", "image", AddImage),
        ("Add video object", "", "clapperboard", AddVideo),
        ("Add text object", "", "type", AddText),
        ("Add colour object", "", "square", AddColour),
        ("Add timer object", "", "timer", AddTimer),
        ("Add vertical canvas", "", "smartphone", AddVertical),
        ("Add screen recording scenes", "", "monitor", AddScreenLayouts),
        ("Start or stop a raw recording", "", "mouse-pointer-2", StudioTake),
        ("Import OBS scenes", "", "import", ImportObs),
        ("Undo", "⌘Z", "undo-2", Undo),
        ("Redo", "⇧⌘Z", "redo-2", Redo),
        ("Settings", "⌘,", "settings", Settings),
        ("Set up for this computer", "", "sparkles", Setup),
        ("Mute or unmute microphones", "⇧⌘M", "mic-off", Mics),
    ];
    out.extend(fixed.iter().map(|(label, hint, icon, action)| Entry {
        label: label.to_string(),
        hint,
        icon,
        action: action.clone(),
    }));
    out.extend(TransitionKind::ALL.iter().map(|k| Entry {
        label: format!("Transition: {}", k.label()),
        hint: "",
        icon: "arrow-right-left",
        action: Transition(*k),
    }));
    out
}

/// Entries matching `query`, best first.
#[cfg(test)]
pub(super) fn matches(workspace: &Workspace, cue_scenes: bool, query: &str) -> Vec<Entry> {
    matches_with(workspace, cue_scenes, Vec::new(), query)
}

/// The layouts as palette entries: the presets, the ones saved (to switch to or delete), and
/// saving the panels as they are.
fn layout_entries(saved: &[String]) -> Vec<Entry> {
    let mut out: Vec<Entry> = super::modes::Preset::ALL
        .iter()
        .map(|p| Entry {
            label: format!("Layout: {}", p.name()),
            hint: "",
            icon: "layout-dashboard",
            action: PaletteAction::Layout(p.name().to_string()),
        })
        .collect();
    for name in saved {
        out.push(Entry {
            label: format!("Layout: {name}"),
            hint: "",
            icon: "layout-dashboard",
            action: PaletteAction::Layout(name.clone()),
        });
        out.push(Entry {
            label: format!("Delete layout: {name}"),
            hint: "",
            icon: "trash",
            action: PaletteAction::DeleteLayout(name.clone()),
        });
    }
    out.push(Entry { label: "Save panels as a new layout".into(), hint: "", icon: "plus", action: PaletteAction::SaveLayout });
    out.push(Entry { label: "Reset layout".into(), hint: "", icon: "rotate-ccw", action: PaletteAction::ResetLayout });
    // every panel, as the Window menu lists them (Windows has no menu bar)
    for (name, title, _) in super::dock_windows::PANELS.iter().flat_map(|g| g.iter()) {
        out.push(Entry { label: format!("Window: {title}"), hint: "", icon: "app-window", action: PaletteAction::Panel(name) });
    }
    // running plugins' commands, under their names
    for (package, name, c) in crate::helpers_host::commands() {
        out.push(Entry { label: format!("{name}: {}", c.title), hint: "Plugin", icon: "puzzle", action: PaletteAction::Plugin(package, c.id) });
    }
    out
}

/// `matches` with more entries (the layouts) among the rest.
pub(super) fn matches_with(workspace: &Workspace, cue_scenes: bool, extra: Vec<Entry>, query: &str) -> Vec<Entry> {
    let mut scored: Vec<(u32, usize, Entry)> = entries(workspace, cue_scenes)
        .into_iter()
        .chain(extra)
        .enumerate()
        .filter_map(|(i, e)| score(query, &e.label).map(|s| (s, i, e)))
        .collect();
    scored.sort_by_key(|(s, i, _)| (*s, *i));
    scored.into_iter().map(|(.., e)| e).collect()
}

impl StudioWindow {
    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return self.close_palette(window, cx);
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type a command or scene…"));
        input.update(cx, |s, cx| s.focus(window, cx));
        let events = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::Change => {
                if let Some(p) = &mut this.palette {
                    p.selected = 0;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.run_selected(window, cx),
            InputEvent::Blur => this.close_palette(window, cx),
            _ => {}
        });
        let saved_modes = self.saved_modes(cx);
        let projects = self
            .studio
            .read(cx)
            .workspace_dir()
            .map(|ws| lightair_render::sequence::Project::list(&ws))
            .unwrap_or_default();
        self.palette = Some(Palette { input, selected: 0, saved_modes, projects, _events: events });
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn palette_matches(&self, cx: &App) -> Vec<Entry> {
        let Some(p) = &self.palette else { return vec![] };
        let query = p.input.read(cx).value().to_string();
        let mut extra = if self.place == super::Place::Editor {
            // the Editor's layouts and commands while it shows
            let mut out: Vec<Entry> = super::editor_dock::EditorLayout::ALL
                .iter()
                .map(|l| Entry { label: format!("Layout: {}", l.name()), hint: "", icon: "layout-dashboard", action: PaletteAction::Layout(l.name().to_string()) })
                .collect();
            out.push(Entry { label: "Reset layout".into(), hint: "", icon: "rotate-ccw", action: PaletteAction::ResetLayout });
            out.extend(crate::editor::commands::COMMANDS.iter().map(|(cmd, id, name, _, _)| {
                let keys = cmd.keys();
                Entry {
                    label: format!("Editor: {}", name.trim_end_matches('…')),
                    hint: if keys.is_empty() { "" } else { crate::editor::commands::display_static(&keys) },
                    icon: "clapperboard",
                    action: PaletteAction::Editor(id),
                }
            }));
            out
        } else {
            layout_entries(&p.saved_modes)
        };
        // the workspace's Editor projects, by name
        extra.extend(p.projects.iter().map(|p| Entry {
            label: if p.newer { format!("Editor: open {} (read-only)", p.name) } else { format!("Editor: open {}", p.name) },
            hint: "",
            icon: "film",
            action: PaletteAction::EditorProject(p.id),
        }));
        matches_with(self.studio.read(cx).workspace(), self.cue_scenes, extra, &query)
    }

    fn run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.palette.as_ref().map_or(0, |p| p.selected);
        let Some(entry) = self.palette_matches(cx).into_iter().nth(selected) else { return };
        self.close_palette(window, cx);
        self.run_palette_action(entry.action, window, cx);
    }

    pub(super) fn run_palette_action(&mut self, action: PaletteAction, window: &mut Window, cx: &mut Context<Self>) {
        use PaletteAction::*;
        match action {
            Editor(id) => {
                if let Some(cmd) = crate::editor::commands::Cmd::by_id(id) {
                    self.editor.update(cx, |e, cx| e.run(cmd, cx));
                }
            }
            EditorProject(id) => {
                self.show_place(super::Place::Editor, cx);
                self.editor.update(cx, |e, cx| e.open_project(id, cx));
            }
            Scene(id) => {
                let cue_scenes = self.cue_scenes;
                self.studio.update(cx, |s, cx| {
                    s.select_scene(id);
                    if cue_scenes {
                        cx.notify();
                    } else {
                        let _ = s.execute(Command::SetProgram { scene: Some(id) }, cx);
                    }
                });
            }
            Take => self.take(cx),
            CueScenes => self.set_cue_scenes(!self.cue_scenes, cx),
            Record => self.studio.update(cx, |s, cx| s.toggle_recording(cx)),
            PauseRecording => self.studio.update(cx, |s, cx| s.pause_recording(cx)),
            Marker => self.studio.update(cx, |s, cx| s.add_marker(cx)),
            SplitRecording => self.studio.update(cx, |s, cx| s.split_recording(cx)),
            GoLive => self.open_go_live(cx),
            Clip => self.studio.update(cx, |s, cx| s.save_clip(cx)),
            Layout(name) => self.switch_mode(&name, window, cx),
            SaveLayout => self.save_layout_as_mode(cx),
            DeleteLayout(name) => self.delete_mode(&name, cx),
            ResetLayout => self.reset_layout(window, cx),
            Panel(name) => self.show_panel(name, cx),
            Plugin(package, command) => {
                // the helper answers on its own time: off the main thread, a problem to the status bar
                let studio = self.studio.clone();
                cx.spawn(async move |_, cx| {
                    let result = cx.background_executor().spawn(async move { crate::helpers_host::run_command(&package, &command) }).await;
                    if let Err(e) = result {
                        studio.update(cx, |s, cx| {
                            s.issue = Some(e.into());
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Replay => self.studio.update(cx, |s, cx| s.replay_last_clip(cx)),
            AddScene => self.add_scene(cx),
            AddImage => self.add_image(window, cx),
            AddVideo => self.add_video(window, cx),
            AddText => self.add_text(cx),
            AddColour => self.add_colour(cx),
            AddTimer => self.add_timer(cx),
            AddVertical => self.add_vertical(cx),
            AddScreenLayouts => self.add_screen_layouts(cx),
            StudioTake => self.studio_take(cx),
            ImportObs => self.import_obs(window, cx),
            Transition(kind) => {
                let current = self.studio.read(cx).workspace().transition;
                self.exec(Command::SetTransition { settings: TransitionSettings { kind, ..current } }, cx);
            }
            Undo => self.studio.update(cx, |s, cx| s.undo(cx)),
            Redo => self.studio.update(cx, |s, cx| s.redo(cx)),
            Settings => self.toggle_settings(cx),
            Setup => self.open_setup(cx),
            Mics => self.studio.update(cx, |s, cx| s.toggle_mics(cx)),
        }
    }

    /// The palette overlay, when open.
    pub(super) fn palette_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let list = self.palette_matches(cx);
        let count = list.len();
        let selected = p.selected.min(count.saturating_sub(1));
        let now = std::time::Instant::now();
        let mut moving = false;
        let rows = list.into_iter().take(12).enumerate().map(|(i, e)| {
            let action = e.action;
            // the chosen row's background fades in, and the row it left fades out
            let lit = ui::motion::remembered(
                &("palette-row-lit", i).into(),
                if i == selected { 1.0 } else { 0.0 },
                now,
            );
            moving |= lit.moving(now);
            let lit = lit.value(now);
            div()
                .id(("palette-row", i))
                .flex()
                .items_center()
                .gap_2()
                .h(px(34.))
                .px_3()
                .rounded(px(6.))
                .cursor_pointer()
                .bg(ui::motion::mix_color(tok::bg_selected().opacity(0.0), tok::bg_selected(), lit))
                .hover(|d| d.bg(tok::bg_raised()))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_palette(window, cx);
                    this.run_palette_action(action.clone(), window, cx);
                }))
                .child(ui::icon(e.icon).flex_none().size(px(15.)).text_color(tok::text_secondary()))
                .child(div().flex_1().min_w_0().truncate().child(e.label))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .child(crate::ui::keys_label(e.hint).into_owned()),
                )
        });
        let rows: Vec<_> = rows.collect();
        if moving {
            self.motion_frame.set(true);
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(96.))
                .bg(tok::scrim())
                // a sheet: nothing behind it takes the mouse (scrolling here never pans the canvas)
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .child(
                    div()
                        .id("palette")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w(px(520.))
                        .max_h(px(480.))
                        .p_2()
                        .rounded(px(12.))
                        .bg(tok::bg_raised())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                            let step: isize = match ev.keystroke.key.as_str() {
                                "down" => 1,
                                "up" => -1,
                                "escape" => {
                                    this.close_palette(window, cx);
                                    cx.stop_propagation();
                                    return;
                                }
                                _ => return,
                            };
                            if let Some(p) = &mut this.palette {
                                let last = count.saturating_sub(1).min(11) as isize;
                                p.selected = (p.selected as isize + step).clamp(0, last) as usize;
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(TextInput::new(&p.input))
                        .child(div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .when(count == 0, |d| {
                                    d.child(div().px_3().py_2().text_color(tok::text_tertiary()).child("No matches"))
                                })
                                .children(rows))
                        .tooltip(|w, cx| Tooltip::new("↑↓ to choose, ↩ to run, Esc to close").build(w, cx)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{matches, score};
    use lightair_model::{Workspace, Scene};

    #[test]
    fn scoring() {
        assert_eq!(score("", "Anything"), Some(0));
        assert!(score("rec", "Start or stop recording").is_some());
        assert!(score("xyz", "Take").is_none());
        assert!(score("ta", "Take").unwrap() < score("ta", "Rotate all").unwrap(), "prefix first");
    }

    #[test]
    fn scenes_and_commands_are_found() {
        let mut p = Workspace::new("P");
        p.scenes.push(std::sync::Arc::new(Scene::new("Be Right Back")));
        assert_eq!(matches(&p, false, "brb")[0].label, "Be Right Back");
        assert_eq!(matches(&p, false, "cue")[0].label, "Cue scenes");
        assert_eq!(matches(&p, true, "cue")[0].label, "Cue scenes: turn off");
        assert!(matches(&p, false, "slide").iter().any(|e| e.label == "Transition: Slide"));
    }
}
