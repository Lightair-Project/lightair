//! New project (docs/plans/editor-compositions-design.md, screen 6): a sheet with the name, My
//! templates (a project saved as one; its variables filled here) above the blank shapes, and
//! Create. Also File › Save as Template… (the project as it is, named).

use std::collections::{BTreeMap, HashMap};

use lightair_render::sequence::{Project, Variable, VariableKind};
use serde_json::Value;

use super::comp_ui::{SetValue, label_of};
use super::*;

/// The blank shapes: name, size, glyph's box (w, h within 26 px).
/// A blank shape: its name, size and glyph.
type Shape = (&'static str, (u32, u32), (f32, f32));
const SHAPES: [Shape; 4] = [
    ("Landscape", (1920, 1080), (26.0, 15.0)),
    ("Vertical", (1080, 1920), (13.0, 23.0)),
    ("Square", (1080, 1080), (19.0, 19.0)),
    ("Portrait", (1080, 1350), (17.0, 21.0)),
];

/// A template as the sheet shows it.
#[derive(Clone)]
pub(super) struct Template {
    pub id: String,
    pub name: String,
    pub size: (u32, u32),
    pub fps: f64,
    pub duration_ms: u64,
    pub variables: Vec<Variable>,
    pub file: PathBuf,
}

/// The sheet, open.
pub(super) struct NewSheet {
    pub templates: Vec<Template>,
    /// The template picked, or else the blank shape.
    pub picked: Option<usize>,
    pub shape: usize,
    /// The name was typed (it no longer follows the first text variable).
    pub name_typed: bool,
    pub values: BTreeMap<String, Value>,
    pub posters: HashMap<String, Option<PathBuf>>,
}

/// The workspace's templates, read (their variables with their kinds).
fn read_templates(ws: &std::path::Path) -> Vec<Template> {
    let mut out: Vec<Template> = super::templates::list(ws)
        .into_iter()
        .filter_map(|t| {
            let id = t["id"].as_str()?.to_string();
            let file = super::templates::dir(ws).join(format!("{id}.json"));
            let p: Project = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
            let first = p.canvases.first()?;
            Some(Template {
                id,
                name: p.name.clone(),
                size: first.sequence.size,
                fps: first.sequence.fps,
                duration_ms: first.sequence.duration_ms(),
                variables: p.variables.clone(),
                file,
            })
        })
        .collect();
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

/// A template's poster: its first canvas a third of the way in, drawn small, kept in the cache.
fn make_poster(t: Template, tx: std::sync::mpsc::Sender<Done>) {
    let made = (|| {
        let stamp =
            std::fs::metadata(&t.file).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let dir = lightair_platform::paths::data_dir().join("cache").join("templates");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("{}-{stamp}.png", t.id));
        if path.is_file() {
            return Some(path);
        }
        let p: Project = serde_json::from_slice(&std::fs::read(&t.file).ok()?).ok()?;
        let p = p.resolved(&BTreeMap::new());
        let c = p.canvases.first()?;
        let owned = Owned {
            media: p.media.clone(),
            seq: c.sequence.clone(),
            compounds: p.compounds.clone(),
            multicams: p.multicams.clone(),
            variables: p.variables.clone(),
            values: p.values.clone(),
        };
        let (w, h) = c.sequence.size;
        let size = (320, ((320.0 * h as f32 / w.max(1) as f32).round() as u32).max(2));
        let mut r = SequenceRenderer::new_with(owned.view(), Some(size)).ok()?;
        r.set_frame_source(super::compositions::source());
        let at = c.sequence.duration_ms() / 3;
        lightair_render::face_blur::prepare_at(owned.view(), at);
        let mut px = r.frame(at);
        let out = r.out_size();
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        image::RgbaImage::from_raw(out.0, out.1, px)?.save(&path).ok()?;
        Some(path)
    })();
    let _ = tx.send(Done::Comp(super::comp_ui::CompDone::TemplatePoster(t.id, made)));
}

impl EditSession {
    /// New Project…: the sheet open (the workspace's templates read, their posters asked for).
    pub(super) fn open_new_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.clone().or_else(|| self.studio.read(cx).workspace_dir()) else { return };
        let templates = read_templates(&ws);
        for t in templates.iter().cloned() {
            let tx = self.tx.clone();
            std::thread::spawn(move || make_poster(t, tx));
        }
        let size = crate::prefs::load_from(&crate::prefs::path()).editor.size;
        let shape = SHAPES.iter().position(|s| s.1 == size).unwrap_or(0);
        self.comp.inputs.remove("sheet-name");
        ui::motion::forget_reveals(&["sheet-vars"]);
        self.comp.sheet = Some(NewSheet {
            templates,
            picked: None,
            shape,
            name_typed: false,
            values: BTreeMap::new(),
            posters: HashMap::new(),
        });
        cx.notify();
    }

    fn close_new_sheet(&mut self, cx: &mut Context<Self>) {
        self.comp.sheet = None;
        cx.notify();
    }

    /// The sheet's text fields kept in step (where there's a window): the name, and the picked
    /// template's text values.
    pub(super) fn sync_new_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.comp.sheet else { return };
        let template = s.picked.and_then(|i| s.templates.get(i)).cloned();
        let name = match (&template, s.name_typed) {
            (Some(t), false) => {
                let first = t
                    .variables
                    .iter()
                    .find(|v| v.kind == VariableKind::Text)
                    .map(|v| s.values.get(&v.name).cloned().unwrap_or_else(|| v.default.clone()));
                match first.map(|v| lightair_render::variables::text_of(&v)).filter(|w| !w.trim().is_empty()) {
                    Some(w) => format!("{} · {w}", t.name),
                    None => t.name.clone(),
                }
            }
            (None, false) => String::new(),
            _ => self.comp.inputs.get("sheet-name").map(|i| i.read(cx).value().to_string()).unwrap_or_default(),
        };
        let first = !self.comp.inputs.contains_key("sheet-name");
        let set: SetValue = std::rc::Rc::new(|this: &mut EditSession, _: Value, cx: &mut Context<EditSession>| {
            if let Some(s) = &mut this.comp.sheet {
                s.name_typed = true;
            }
            cx.notify();
        });
        self.want_text("sheet-name", &name, "Project name", set, window, cx);
        if first && let Some(i) = self.comp.inputs.get("sheet-name").cloned() {
            i.update(cx, |s, cx| s.focus(window, cx));
        }
        if let Some(t) = template {
            let values = self.comp.sheet.as_ref().map(|s| s.values.clone()).unwrap_or_default();
            for v in t.variables.iter().filter(|v| v.kind == VariableKind::Text).take(8) {
                let now = values.get(&v.name).cloned().unwrap_or_else(|| v.default.clone());
                self.want_text(
                    &format!("sheet-v-{}-{}", t.id, v.name),
                    &lightair_render::variables::text_of(&now),
                    "Empty",
                    sheet_setter(v.name.clone()),
                    window,
                    cx,
                );
            }
        }
    }

    /// Create: the template copied into a new project with these values, or a blank one of the
    /// shape picked; then opened.
    fn create_from_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.comp.sheet.take() else { return };
        let Some(ws) = self.workspace.clone().or_else(|| self.studio.read(cx).workspace_dir()) else { return };
        let typed =
            self.comp.inputs.get("sheet-name").map(|i| i.read(cx).value().trim().to_string()).unwrap_or_default();
        match s.picked.and_then(|i| s.templates.get(i)) {
            Some(t) => {
                let name = if typed.is_empty() { t.name.clone() } else { typed };
                match super::templates::instantiate(&ws, &t.id, Some(&name)) {
                    Ok(id) => {
                        // the values filled in, as the project's values
                        if !s.values.is_empty()
                            && let Ok(mut p) = Project::load(&ws, id)
                        {
                            p.values.extend(s.values.clone());
                            let _ = p.save(&ws);
                        }
                        self.workspace = Some(ws);
                        self.open_project(id, cx);
                    }
                    Err(e) => self.note = Some(format!("The template couldn’t be opened: {e}").into()),
                }
            }
            None => {
                let size = SHAPES[s.shape.min(SHAPES.len() - 1)].1;
                if self.new_project(if typed.is_empty() { "Untitled" } else { &typed }, cx).is_some() {
                    // the shape picked: the new project's canvas is that size from the start
                    let ws = self.workspace.clone();
                    let mut changed = false;
                    if let (Some(p), Some(ws)) = (self.project.as_mut(), ws)
                        && p.canvases[0].sequence.size != size
                    {
                        p.canvases[0].sequence.size = size;
                        let _ = p.save(&ws);
                        changed = true;
                    }
                    if changed {
                        self.revision += 1;
                        self.restart_renderer(cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// The sheet, over the Editor.
    pub(super) fn new_project_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.comp.sheet.as_ref()?;
        let picked = s.picked.and_then(|i| s.templates.get(i)).cloned();
        let mut body = div()
            .id("sheet-body")
            .flex()
            .flex_col()
            .gap_2()
            .px_5()
            .pt_1()
            .pb_4()
            .scroll_y("sheet-body")
            .flex_1()
            .min_h_0();
        body = body.children(self.comp.inputs.get("sheet-name").map(TextInput::new));

        // my templates
        let mut grid = div().grid().grid_cols(3).gap_3();
        for (i, t) in s.templates.iter().enumerate() {
            let on = s.picked == Some(i);
            let id = ElementId::Name(SharedString::from(format!("sheet-t-{}", t.id)));
            let now = std::time::Instant::now();
            let ring = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
            let poster = s.posters.get(&t.id).cloned().flatten();
            let (file, tid) = (t.file.clone(), t.id.clone());
            let me = cx.entity().downgrade();
            let n = t.variables.len();
            grid = grid.child(
                div()
                    .id(id)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .aspect_ratio(16.0 / 9.0)
                            .rounded(px(6.))
                            .overflow_hidden()
                            .bg(rgb(0x101012))
                            .border_2()
                            .border_color(ui::motion::mix_color(tok::border(), rgb(0xFFFFFF).into(), ring.value(now)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|d| match poster {
                                Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Cover)),
                                None => d.child(ui::icon("layout-template").size(px(18.)).text_color(rgb(0x71717A))),
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(t.name.clone()),
                    )
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(match n {
                        0 => "No variables".to_string(),
                        1 => "1 variable".to_string(),
                        n => format!("{n} variables"),
                    }))
                    .child(ui::motion::ticking(ring.moving(now)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = &mut this.comp.sheet {
                            s.picked = Some(i);
                            s.values.clear();
                        }
                        cx.notify();
                    }))
                    .context_menu(move |menu, _, _| {
                        let (f1, f2, me, tid) = (file.clone(), file.clone(), me.clone(), tid.clone());
                        menu.item(
                            PopupMenuItem::new(if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" })
                                .icon(ui::icon("folder"))
                                .on_click(move |_, _, _| {
                                    let _ = lightair_platform::files::reveal(&f1);
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new("Delete Template").icon(ui::icon("trash")).on_click(move |_, _, cx| {
                                let _ = std::fs::remove_file(&f2);
                                let tid = tid.clone();
                                let _ = me.update(cx, |this, cx| {
                                    if let Some(s) = &mut this.comp.sheet {
                                        s.templates.retain(|t| t.id != tid);
                                        s.picked = None;
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                    }),
            );
        }
        let templates = if s.templates.is_empty() {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(38.))
                .px_3()
                .rounded(px(8.))
                .border_1()
                .border_dashed()
                .border_color(tok::border_strong())
                .child(ui::icon("layout-template").flex_none().size(px(14.)).text_color(tok::text_tertiary()))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child("Save any project as a template from the project menu › Save as Template…"),
                )
                .into_any_element()
        } else {
            grid.into_any_element()
        };
        body = body
            .child(super::comp_ui::section_title(
                "My templates",
                (!s.templates.is_empty()).then_some(s.templates.len()),
            ))
            .child(templates);

        // the picked template's variables (at most eight)
        let vars_block = picked.as_ref().map(|t| {
            let mut col = div().flex().flex_col().gap_1().child(
                div()
                    .mt_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(tok::border())
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text())
                    .child(format!("{}’s variables", t.name)),
            );
            for v in t.variables.iter().take(8) {
                let key = format!("sheet-v-{}-{}", t.id, v.name);
                let value = s.values.get(&v.name).cloned().unwrap_or_else(|| v.default.clone());
                let control = if v.kind == VariableKind::Number {
                    div()
                        .flex()
                        .child(self.value_control(&key, v, Some(&value), None, sheet_setter(v.name.clone()), cx))
                        .into_any_element()
                } else {
                    self.value_control(&key, v, Some(&value), None, sheet_setter(v.name.clone()), cx)
                };
                col = col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .min_h(px(30.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(92.))
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child(label_of(v)),
                        )
                        .child(div().flex().flex_1().min_w_0().child(control)),
                );
                if let Some(sw) = self.colour_swatches(&key, 104.0, sheet_setter(v.name.clone()), cx) {
                    col = col.child(sw);
                }
            }
            if t.variables.len() > 8 {
                col = col.child(looks::line("More in the Variables panel"));
            }
            col
        });
        let shown = vars_block.is_some();
        body = body.child(ui::motion::reveal("sheet-vars", 8.0, shown, move || vars_block.unwrap_or_else(div)));

        // blank shapes
        let mut shapes = div().grid().grid_cols(4).gap_2();
        for (i, (name, _, glyph)) in SHAPES.iter().enumerate() {
            let on = s.picked.is_none() && s.shape == i;
            let id = ElementId::Name(SharedString::from(format!("sheet-shape-{i}")));
            let now = std::time::Instant::now();
            let ring = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
            shapes = shapes.child(
                div()
                    .id(id)
                    .h(px(78.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .border_2()
                    .border_color(ui::motion::mix_color(tok::bg_raised(), rgb(0xFFFFFF).into(), ring.value(now)))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(
                        div().size(px(26.)).flex().items_center().justify_center().child(
                            div()
                                .w(px(glyph.0))
                                .h(px(glyph.1))
                                .rounded(px(2.))
                                .border_1()
                                .border_color(tok::text_secondary()),
                        ),
                    )
                    .child(div().text_size(px(12.)).text_color(tok::text()).child(*name))
                    .child(ui::motion::ticking(ring.moving(now)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = &mut this.comp.sheet {
                            s.picked = None;
                            s.shape = i;
                        }
                        cx.notify();
                    })),
            );
        }
        body = body.child(super::comp_ui::section_title("Blank", None)).child(shapes);

        // the footer: what it'll be
        let summary = match &picked {
            Some(t) => format!(
                "{}×{} · {} fps · {}",
                t.size.0,
                t.size.1,
                fps_label(t.fps),
                super::comp_ui::short_len(t.duration_ms)
            ),
            None => {
                let d = crate::prefs::load_from(&crate::prefs::path()).editor;
                let size = SHAPES[s.shape.min(3)].1;
                format!("{}×{} · {} fps", size.0, size.1, fps_label(d.fps))
            }
        };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .bg(tok::bg_app().opacity(0.35))
            .child(div().flex_1().text_size(px(12.)).text_color(tok::text_tertiary()).child(summary))
            .child(
                Button::new("sheet-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_new_sheet(cx))),
            )
            .child(
                Button::new("sheet-create")
                    .label("Create")
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.create_from_sheet(cx))),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.6))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_new_sheet(cx)))
                .child(
                    div()
                        .id("new-project-sheet")
                        .flex()
                        .flex_col()
                        .w(px(560.))
                        .max_h(relative(0.9))
                        .overflow_hidden()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                            match ev.keystroke.key.as_str() {
                                "escape" => this.close_new_sheet(cx),
                                "enter" => this.create_from_sheet(cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(48.))
                                .px_5()
                                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("New project"))
                                .child(div().flex_1())
                                .child(
                                    ui::icon_button("sheet-x", "x", tok::text_tertiary())
                                        .on_click(cx.listener(|this, _, _, cx| this.close_new_sheet(cx))),
                                ),
                        )
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    // ------------------------------------------------------------ Save as Template…

    /// Save as Template…: its name typed beside the project's (Return saves).
    pub(super) fn start_template_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project.as_ref().map(|p| p.name.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Template name"));
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_string();
                this.comp.template_naming = None;
                if !name.is_empty() {
                    this.save_as_template(&name, cx);
                }
                cx.notify();
            }
            InputEvent::Blur => {
                this.comp.template_naming = None;
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        self.comp.template_naming = Some(input);
        cx.notify();
    }

    /// The project saved as a template called `name`.
    pub(super) fn save_as_template(&mut self, name: &str, cx: &mut Context<Self>) {
        let (Some(ws), Some(p)) = (self.workspace.clone(), self.project.as_ref()) else { return };
        self.note = Some(match super::templates::save(&ws, p, name) {
            Ok(_) => format!("Saved as the template “{name}”: New project lists it").into(),
            Err(e) => format!("It couldn’t be saved as a template: {e}").into(),
        });
        cx.notify();
    }

    /// The template's name field, beside the project picker while it's typed.
    pub(super) fn template_naming_field(&self) -> Option<AnyElement> {
        self.comp
            .template_naming
            .as_ref()
            .map(|i| div().w(px(200.)).child(TextInput::new(i).small()).into_any_element())
    }
}

/// A setter for a value of the sheet's template.
fn sheet_setter(name: String) -> SetValue {
    std::rc::Rc::new(move |this: &mut EditSession, v: Value, cx: &mut Context<EditSession>| {
        if let Some(s) = &mut this.comp.sheet {
            s.values.insert(name.clone(), v);
        }
        cx.notify();
    })
}
