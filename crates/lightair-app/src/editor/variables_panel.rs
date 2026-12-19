//! The Variables panel (docs/plans/editor-compositions-design.md, screen 2): the project's
//! variables, one row each (its kind, label, name and how many places use it, its value), a value
//! typed redrawing the canvas at once (one undo step per field); + adds one, a right-click renames,
//! changes the kind or deletes; "3 uses" unfolds them (a click picks that clip); Preview with
//! row… fills the values from a row of a JSON or CSV file, the canvas drawn with them, without
//! changing the project's.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use lightair_render::sequence::{Variable, VariableKind};
use serde_json::Value;

use super::comp_ui::{KINDS, SetValue, default_for, kind_icon, kind_name, label_of};
use gpui_kit::component::Disableable;

use super::*;

/// One place a variable is used: the clip, its name and colour, and where it is ("V3 0:04").
#[derive(Clone)]
pub(super) struct Use {
    clip: Id,
    canvas: Id,
    name: String,
    colour: u32,
    place: String,
}

/// A variable being named (new, or renamed: its name).
pub(super) struct Naming {
    pub renaming: Option<String>,
    pub kind: VariableKind,
    pub input: Option<Entity<InputState>>,
    /// A choice's choices, by commas ("Small, Medium, Large"); the field focused first when
    /// the card was opened to edit them.
    pub choices: Option<Entity<InputState>>,
    pub choices_first: bool,
}

/// Choices typed by commas: trimmed, empty ones and repeats dropped.
fn choices_of(typed: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in typed.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        if !out.iter().any(|o| o == c) {
            out.push(c.to_string());
        }
    }
    out
}

/// A row of a file being previewed.
pub(super) struct Preview {
    pub file: PathBuf,
    pub columns: Vec<String>,
    pub rows: Vec<serde_json::Map<String, Value>>,
    pub at: usize,
    /// Variables typed over while previewing: back to the project's value.
    pub dropped: HashSet<String>,
}

#[derive(Default)]
pub(super) struct VarsState {
    /// The variable whose uses are unfolded.
    pub open_uses: Option<String>,
    pub naming: Option<Naming>,
    pub preview: Option<Preview>,
    /// The uses, worked out for a revision (not on every draw).
    pub uses_for: Option<u64>,
    pub uses: HashMap<String, Vec<Use>>,
    subs: Vec<Subscription>,
}

/// `reveal` takes ids that live as long as the app: one kept per variable's name.
fn static_id(prefix: &str, name: &str) -> &'static str {
    static KEPT: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let id = format!("{prefix}-{name}");
    let mut kept = KEPT.lock().unwrap();
    if let Some(k) = kept.iter().find(|k| **k == id) {
        return k;
    }
    let k: &'static str = Box::leak(id.into_boxed_str());
    kept.push(k);
    k
}

/// A label as a variable's name: "Guest name" → `guest_name`.
pub(super) fn name_of_label(label: &str) -> String {
    let mut out = String::new();
    for c in label.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_string();
    if out.is_empty() { "variable".into() } else { out }
}

/// A value as a file's row gives it, made the variable's kind ("12" a number, "yes" on).
pub(super) fn value_from_row(v: &Variable, raw: &Value) -> Value {
    let text = lightair_render::variables::text_of(raw);
    match v.kind {
        VariableKind::Number => lightair_render::variables::number_of(raw)
            .map_or(raw.clone(), |n| if n.fract() == 0.0 { serde_json::json!(n as i64) } else { serde_json::json!(n) }),
        VariableKind::Toggle => match raw {
            Value::Bool(_) => raw.clone(),
            _ => Value::Bool(matches!(text.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on" | "y")),
        },
        _ => raw.clone(),
    }
}

impl EditSession {
    /// The Variables panel, its fields kept in step (it needs the window for them).
    pub(super) fn variables_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.work_out_uses();
        self.sync_var_inputs(window, cx);
        self.variables_panel(cx).into_any_element()
    }

    /// Each variable's uses, once per change to the project.
    fn work_out_uses(&mut self) {
        if self.comp.vars.uses_for == Some(self.revision) {
            return;
        }
        self.comp.vars.uses_for = Some(self.revision);
        let mut uses: HashMap<String, Vec<Use>> = HashMap::new();
        let Some(p) = self.project.as_ref() else {
            self.comp.vars.uses = uses;
            return;
        };
        for canvas in &p.canvases {
            let seq = &canvas.sequence;
            let view = SeqRef::new(&p.media, seq);
            for (ti, t) in seq.tracks.iter().enumerate() {
                let n = match t.kind {
                    TrackKind::Video => seq.tracks[ti..].iter().filter(|x| x.kind == t.kind).count(),
                    TrackKind::Audio => seq.tracks[..=ti].iter().filter(|x| x.kind == t.kind).count(),
                };
                let letter = if t.kind == TrackKind::Video { "V" } else { "A" };
                for c in &t.clips {
                    let m = p.media(c.media);
                    let mut names: Vec<String> = c.bind.values().cloned().collect();
                    if let Some(Content::Text(st)) = &c.content {
                        for v in &p.variables {
                            let n = &v.name;
                            if st.text.contains(&format!("{{{{ {n} "))
                                || st.text.contains(&format!("{{{{{n}}}}}"))
                                || st.text.contains(&format!("{{{{{n} "))
                                || st.text.contains(&format!("{{{{{n}|"))
                                || st.text.contains(&format!("vars.{n}"))
                            {
                                names.push(n.clone());
                            }
                        }
                    }
                    // a composition's variable with the project's name takes the project's value
                    if let Some(info) = m.and_then(|m| m.composition.as_ref()) {
                        for v in &info.variables {
                            if !c.values.contains_key(&v.name)
                                && !c.bind.contains_key(&format!("values.{}", v.name))
                                && p.variables.iter().any(|x| x.name == v.name)
                            {
                                names.push(v.name.clone());
                            }
                        }
                    }
                    names.sort();
                    names.dedup();
                    if names.is_empty() {
                        continue;
                    }
                    let colour = match (&c.content, m) {
                        (Some(Content::Text(_)), _) => 0xB45309,
                        (Some(Content::Shape(_)), _) => 0xBE185D,
                        (_, Some(m)) if m.kind == MediaKind::Composition => super::lanes::OLIVE,
                        (_, Some(m)) if m.kind == MediaKind::Audio => 0x1E4E8C,
                        _ => 0x0E7C86,
                    };
                    let u = Use {
                        clip: c.id,
                        canvas: canvas.id,
                        name: docked::clip_name(&view, c),
                        colour,
                        place: format!("{letter}{n} {}", super::comp_ui::short_len(c.start_ms)),
                    };
                    for n in names {
                        uses.entry(n).or_default().push(u.clone());
                    }
                }
            }
        }
        self.comp.vars.uses = uses;
    }

    /// The values shown now: a previewed row's where it gives one, else the project's.
    pub(super) fn shown_values(&self) -> BTreeMap<String, Value> {
        let Some(p) = self.project.as_ref() else { return BTreeMap::new() };
        let mut values = lightair_render::variables::values_of(&p.variables, &p.values);
        if let Some(pr) = &self.comp.vars.preview
            && let Some(row) = pr.rows.get(pr.at)
        {
            for v in p.variables.iter().filter(|v| !pr.dropped.contains(&v.name)) {
                if let Some(col) = super::batch::column_for(v, &pr.columns)
                    && let Some(raw) = row.get(&col)
                {
                    values.insert(v.name.clone(), value_from_row(v, raw));
                }
            }
        }
        values
    }

    /// The canvas as the player draws it: the project, with a previewed row's values.
    pub(super) fn owned_shown(&self) -> Option<Owned> {
        let mut o = self.owned()?;
        if self.comp.vars.preview.is_some() {
            o.values = self.shown_values();
        }
        Some(o)
    }

    /// The player draws again with the values shown now.
    fn redraw_values(&mut self) {
        self.pending.lock().unwrap().seq = self.owned_shown();
        self.request(self.playhead);
    }

    fn var_setter(name: String) -> SetValue {
        Rc::new(move |this: &mut EditSession, v: Value, cx: &mut Context<EditSession>| {
            let name = name.clone();
            // typing over a previewed value ends the preview for it alone
            if let Some(pr) = &mut this.comp.vars.preview {
                pr.dropped.insert(name.clone());
            }
            this.change_project(
                |p| {
                    p.values.insert(name, v);
                },
                cx,
            );
            this.redraw_values();
        })
    }

    /// The text fields the rows show (and the one naming a variable), kept in step.
    fn sync_var_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let values = self.shown_values();
        for v in &vars {
            let key = format!("pv-{}", v.name);
            match v.kind {
                VariableKind::Text => {
                    let now = values.get(&v.name).map(lightair_render::variables::text_of).unwrap_or_default();
                    self.want_text(&key, &now, "Empty", Self::var_setter(v.name.clone()), window, cx);
                }
                VariableKind::Colour if self.comp.colour_open.as_deref() == Some(key.as_str()) => {
                    let hex = values.get(&v.name).map(super::comp_ui::hex_of).unwrap_or_default();
                    self.want_text(
                        &format!("{key}-hex"),
                        &hex,
                        "#RRGGBB",
                        super::comp_ui::hex_setter(Self::var_setter(v.name.clone())),
                        window,
                        cx,
                    );
                }
                _ => {}
            }
        }
        // the naming card's field: made and focused the first time
        if let Some(n) = &self.comp.vars.naming
            && n.input.is_none()
        {
            let start =
                n.renaming.as_ref().and_then(|r| vars.iter().find(|v| &v.name == r)).map(label_of).unwrap_or_default();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
            input.update(cx, |s, cx| {
                s.set_value(start, window, cx);
                s.focus(window, cx);
                s.select_all(window, cx);
            });
            let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => this.keep_naming(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
            self.comp.vars.subs.push(sub);
            if let Some(n) = &mut self.comp.vars.naming {
                n.input = Some(input);
            }
        }
        // a choice's choices: their field, made when the card is on Choice
        if let Some(n) = &self.comp.vars.naming
            && n.kind == VariableKind::Choice
            && n.choices.is_none()
        {
            let start = n
                .renaming
                .as_ref()
                .and_then(|r| vars.iter().find(|v| &v.name == r))
                .map(|v| v.choices.join(", "))
                .unwrap_or_default();
            let first = n.choices_first;
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Choices: Small, Medium, Large"));
            input.update(cx, |s, cx| {
                s.set_value(start, window, cx);
                if first {
                    s.focus(window, cx);
                    s.select_all(window, cx);
                }
            });
            let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => this.keep_naming(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            });
            self.comp.vars.subs.push(sub);
            if let Some(n) = &mut self.comp.vars.naming {
                n.choices = Some(input);
            }
        }
    }

    /// The + menu's kind picked: the naming card at the top of the list.
    pub(super) fn start_naming_var(&mut self, kind: VariableKind, renaming: Option<String>, cx: &mut Context<Self>) {
        self.comp.vars.naming = Some(Naming { renaming, kind, input: None, choices: None, choices_first: false });
        cx.notify();
    }

    /// For the check driver: `name`'s card, on its choices.
    pub(super) fn check_edit_choices(&mut self, name: &str, cx: &mut Context<Self>) {
        self.start_editing_choices(name.to_string(), cx);
    }

    /// A choice variable's card, its choices' field focused.
    fn start_editing_choices(&mut self, name: String, cx: &mut Context<Self>) {
        self.comp.vars.naming = Some(Naming {
            renaming: Some(name),
            kind: VariableKind::Choice,
            input: None,
            choices: None,
            choices_first: true,
        });
        cx.notify();
    }

    /// Return in the naming card: the variable kept (a new one with its kind's empty value, or
    /// the one renamed).
    fn keep_naming(&mut self, cx: &mut Context<Self>) {
        let Some(n) = self.comp.vars.naming.take() else { return };
        let label = n.input.as_ref().map(|i| i.read(cx).value().trim().to_string()).unwrap_or_default();
        if label.is_empty() {
            cx.notify();
            return;
        }
        let typed = n
            .choices
            .as_ref()
            .filter(|_| n.kind == VariableKind::Choice)
            .map(|i| choices_of(&i.read(cx).value()))
            .filter(|c| !c.is_empty());
        match n.renaming {
            Some(name) => self.change_project(
                |p| {
                    if let Some(v) = p.variables.iter_mut().find(|v| v.name == name) {
                        v.label = label;
                        if let Some(choices) = typed {
                            // the default and the value stay among the choices
                            if !v.default.as_str().is_some_and(|d| choices.iter().any(|c| c == d)) {
                                v.default = Value::String(choices[0].clone());
                            }
                            if p.values
                                .get(&name)
                                .and_then(Value::as_str)
                                .is_some_and(|x| !choices.iter().any(|c| c == x))
                            {
                                p.values.remove(&name);
                            }
                            v.choices = choices;
                        }
                    }
                },
                cx,
            ),
            None => {
                let taken: HashSet<String> = self
                    .project
                    .as_ref()
                    .map(|p| p.variables.iter().map(|v| v.name.clone()).collect())
                    .unwrap_or_default();
                let base = name_of_label(&label);
                let name = (1..)
                    .map(|i| if i == 1 { base.clone() } else { format!("{base}_{i}") })
                    .find(|n| !taken.contains(n))
                    .unwrap_or(base);
                let choices = match (n.kind, typed) {
                    (VariableKind::Choice, Some(typed)) => typed,
                    (VariableKind::Choice, None) => vec!["One".to_string(), "Two".to_string(), "Three".to_string()],
                    _ => Vec::new(),
                };
                let default = default_for(n.kind, &choices);
                let var = Variable { name, label, kind: n.kind, default, choices };
                self.change_project(|p| p.variables.insert(0, var), cx);
            }
        }
        self.comp.vars.uses_for = None;
        cx.notify();
    }

    /// Preview with row…: the Batch tab's file when Export has one, else one asked for.
    fn start_preview(&mut self, cx: &mut Context<Self>) {
        if let Some((file, columns, rows)) = self.comp.batch.data() {
            self.comp.vars.preview = Some(Preview { file, columns, rows, at: 0, dropped: HashSet::new() });
            self.redraw_values();
            cx.notify();
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Preview".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(file) = paths.into_iter().next() else { return };
            let read = {
                let file = file.clone();
                cx.background_executor().spawn(async move { super::batch::read_rows(&file) }).await
            };
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok((columns, rows)) if !rows.is_empty() => {
                        this.comp.vars.preview = Some(Preview { file, columns, rows, at: 0, dropped: HashSet::new() });
                        this.redraw_values();
                    }
                    Ok(_) => this.note = Some("That file has no rows.".into()),
                    Err(e) => this.note = Some(format!("That file can’t be read: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The preview on row `at` (the Batch tab's Show, ‹ ›).
    pub(super) fn preview_row(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.comp.vars.preview.is_none()
            && let Some((file, columns, rows)) = self.comp.batch.data()
        {
            self.comp.vars.preview = Some(Preview { file, columns, rows, at: 0, dropped: HashSet::new() });
        }
        if let Some(p) = &mut self.comp.vars.preview {
            p.at = at.min(p.rows.len().saturating_sub(1));
        }
        self.redraw_values();
        cx.notify();
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.comp.vars.preview = None;
        self.redraw_values();
        cx.notify();
    }

    fn variables_panel(&self, cx: &mut Context<Self>) -> Div {
        let vars: Vec<Variable> = self.project.as_ref().map(|p| p.variables.clone()).unwrap_or_default();
        let media: Vec<Media> = self.project.as_ref().map(|p| p.media.clone()).unwrap_or_default();
        let values = self.shown_values();
        let me = cx.entity().downgrade();
        let add = {
            let me = me.clone();
            Button::new("vars-add").icon(ui::icon("plus")).xsmall().ghost().tooltip("Add a variable").dropdown_menu(
                move |mut menu, _, _| {
                    menu = menu.min_w(px(168.)).item(PopupMenuItem::label("New variable"));
                    for k in KINDS {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(kind_name(k)).icon(ui::icon(kind_icon(k))).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |this, cx| this.start_naming_var(k, None, cx));
                            },
                        ));
                    }
                    menu
                },
            )
        };
        // the toolbar, or the band of the row being previewed in its place
        let previewing = self.comp.vars.preview.as_ref();
        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .pt_2()
            .px_2()
            .pb_1()
            .pl_3()
            .child(
                Button::new("vars-preview")
                    .label("Preview with row…")
                    .icon(ui::icon("table"))
                    .small()
                    .ghost()
                    .disabled(vars.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.start_preview(cx))),
            )
            .child(div().flex_1())
            .child(add);
        let band = previewing.map(|p| {
            let n = p.rows.len();
            let file = p.file.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            let at = p.at;
            div()
                .m_2()
                .h(px(36.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(8.))
                .bg(tok::info().opacity(0.10))
                .border_1()
                .border_color(tok::info().opacity(0.30))
                .child(ui::icon("table").flex_none().size(px(14.)).text_color(tok::info()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Row {} of {n}", at + 1)),
                        )
                        .child(
                            div().min_w_0().truncate().text_size(px(11.)).text_color(tok::text_tertiary()).child(file),
                        ),
                )
                .child(
                    ui::icon_button("vars-prev", "chevron-left", tok::text_secondary())
                        .tooltip(ui::tip("Previous row"))
                        .on_click(cx.listener(move |this, _, _, cx| this.preview_row(at.saturating_sub(1), cx))),
                )
                .child(
                    ui::icon_button("vars-next", "chevron-right", tok::text_secondary())
                        .tooltip(ui::tip("Next row"))
                        .on_click(cx.listener(move |this, _, _, cx| this.preview_row(at + 1, cx))),
                )
                .child(
                    ui::icon_button("vars-stop", "x", tok::text_secondary())
                        .tooltip(ui::tip("Back to the project's values"))
                        .on_click(cx.listener(|this, _, _, cx| this.stop_preview(cx))),
                )
        });
        let mut list = div().flex().flex_col().gap_0p5().px_2().pb_3();
        // the naming card, at the top
        if let Some(n) = &self.comp.vars.naming {
            let typed = n.input.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
            let derived = match &n.renaming {
                Some(name) => name.clone(),
                None => name_of_label(&typed),
            };
            let mut kinds =
                div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_app()).border_1().border_color(tok::border());
            for k in KINDS {
                let sel = k == n.kind;
                kinds = kinds.child(
                    div()
                        .id(SharedString::from(format!("vars-kind-{}", kind_name(k))))
                        .size(px(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(sel, |d| d.bg(tok::bg_raised()).shadow_sm())
                        .when(!sel, |d| d.hover(|d| d.bg(tok::bg_selected())))
                        .child(ui::icon(kind_icon(k)).size(px(14.)).text_color(if sel {
                            tok::text()
                        } else {
                            tok::text_tertiary()
                        }))
                        .tooltip(ui::tip(kind_name(k)))
                        .when(n.renaming.is_none(), |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(n) = &mut this.comp.vars.naming {
                                    n.kind = k;
                                }
                                cx.notify();
                            }))
                        }),
                );
            }
            list = list.child(
                div()
                    .id("vars-naming")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .mb_1()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .border_1()
                    .border_color(tok::border())
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            this.comp.vars.naming = None;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .children(n.input.as_ref().map(TextInput::new))
                    .child(
                        div().flex().items_center().gap_2().child(kinds).child(div().flex_1()).child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .font_family(ui::MONO)
                                .text_color(tok::text_tertiary())
                                .child(derived),
                        ),
                    )
                    // a choice's choices (grows open when the kind turns to Choice)
                    .child({
                        let field = n.choices.clone();
                        ui::motion::reveal("vars-naming-choices", 8.0, n.kind == VariableKind::Choice, move || {
                            // (room for the field's focus ring, which the reveal would clip)
                            div().pb(px(3.)).children(field.as_ref().map(|i| {
                                TextInput::new(i)
                                    .small()
                                    .prefix(ui::icon("list").size(px(13.)).text_color(tok::text_tertiary()))
                            }))
                        })
                    }),
            );
        }
        if vars.is_empty() && self.comp.vars.naming.is_none() {
            list = list.child(div().px_1().py_2().child(looks::line("No variables yet")));
        }
        for v in &vars {
            list = list.child(self.var_row(v, values.get(&v.name), &media, cx));
            let key = format!("pv-{}", v.name);
            if let Some(sw) = self.colour_swatches(&key, 34.0, Self::var_setter(v.name.clone()), cx) {
                list = list.child(sw);
            }
        }
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(ui::motion::reveal("vars-band", 0.0, band.is_some(), move || div().children(band)))
            .when(previewing.is_none(), |d| d.child(toolbar))
            .child(div().id("vars-list").flex_1().min_h_0().scroll_y("vars-list").child(list))
    }

    /// One variable: its kind, label, name and uses; its value; the uses unfolded under it.
    fn var_row(&self, v: &Variable, value: Option<&Value>, media: &[Media], cx: &mut Context<Self>) -> AnyElement {
        let uses = self.comp.vars.uses.get(&v.name).cloned().unwrap_or_default();
        let n = uses.len();
        let open = self.comp.vars.open_uses.as_deref() == Some(v.name.as_str()) && n > 0;
        let previewed = self
            .comp
            .vars
            .preview
            .as_ref()
            .is_some_and(|p| !p.dropped.contains(&v.name) && super::batch::column_for(v, &p.columns).is_some());
        let key = format!("pv-{}", v.name);
        let name = v.name.clone();
        let control = self.value_control(&key, v, value, Some(116.0), Self::var_setter(v.name.clone()), cx);
        let me = cx.entity().downgrade();
        let used = n;
        let uses_label = match n {
            0 => "Not used".to_string(),
            1 => "1 use".to_string(),
            n => format!("{n} uses"),
        };
        let toggle_name = name.clone();
        let is_choice = v.kind == VariableKind::Choice;
        let row = div()
            .id(SharedString::from(format!("vars-row-{name}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .min_h(px(44.))
            .px(px(10.))
            .rounded(px(6.))
            .when(open, |d| d.bg(tok::bg_raised()))
            .child(ui::icon(kind_icon(v.kind)).flex_none().size(px(14.)).text_color(tok::text_tertiary()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().min_w_0().truncate().text_size(px(12.5)).text_color(tok::text()).child(label_of(v)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(tok::text_tertiary())
                            .child(div().min_w_0().truncate().font_family(ui::MONO).child(v.name.clone()))
                            .child("·")
                            .child(
                                div()
                                    .id(SharedString::from(format!("vars-uses-{name}")))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .when(n > 0, |d| d.cursor_pointer().hover(|d| d.text_color(tok::text())))
                                    .when(open, |d| d.text_color(tok::text()))
                                    .child(uses_label)
                                    .when(open, |d| d.child(ui::icon("chevron-down").size(px(10.))))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let n = toggle_name.clone();
                                        this.comp.vars.open_uses =
                                            if this.comp.vars.open_uses.as_deref() == Some(n.as_str()) {
                                                None
                                            } else {
                                                Some(n)
                                            };
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when(previewed, |d| d.child(div().flex_none().size(px(6.)).rounded_full().bg(tok::info())))
            .child(div().flex_none().w(px(116.)).flex().justify_end().child(control))
            .context_menu(move |menu, window, cx| {
                let (me1, me2, me3, me4) = (me.clone(), me.clone(), me.clone(), me.clone());
                let (n1, n2, n3, n4) = (name.clone(), name.clone(), name.clone(), name.clone());
                let menu =
                    menu.item(PopupMenuItem::new("Rename").icon(ui::icon("pencil")).on_click(move |_, _, cx| {
                        let n = n1.clone();
                        let _ = me1.update(cx, |this, cx| {
                            let kind = this
                                .project
                                .as_ref()
                                .and_then(|p| p.variables.iter().find(|v| v.name == n))
                                .map_or(VariableKind::Text, |v| v.kind);
                            this.start_naming_var(kind, Some(n), cx)
                        });
                    }));
                let menu = if is_choice {
                    menu.item(PopupMenuItem::new("Edit choices").icon(ui::icon("list")).on_click(move |_, _, cx| {
                        let n = n4.clone();
                        let _ = me4.update(cx, |this, cx| this.start_editing_choices(n, cx));
                    }))
                } else {
                    let _ = (me4, n4);
                    menu
                };
                let menu = menu.submenu("Change kind", window, cx, move |mut sub, _, _| {
                    for k in KINDS {
                        let (me, n) = (me2.clone(), n2.clone());
                        sub = sub.item(PopupMenuItem::new(kind_name(k)).icon(ui::icon(kind_icon(k))).on_click(
                            move |_, _, cx| {
                                let n = n.clone();
                                let _ = me.update(cx, |this, cx| this.change_kind(&n, k, cx));
                            },
                        ));
                    }
                    sub
                });
                let delete = if used > 0 {
                    format!("Delete (used in {used} place{})", if used == 1 { "" } else { "s" })
                } else {
                    "Delete".to_string()
                };
                menu.separator().item(PopupMenuItem::new(delete).icon(ui::icon("trash")).disabled(used > 0).on_click(
                    move |_, _, cx| {
                        let n = n3.clone();
                        let _ = me3.update(cx, |this, cx| this.delete_var(&n, cx));
                    },
                ))
            });
        let uses_list = {
            let mut col = div().flex().flex_col().pb_1();
            for (i, u) in uses.into_iter().enumerate() {
                let (clip, canvas) = (u.clip, u.canvas);
                col = col.child(
                    div()
                        .id(SharedString::from(format!("vars-use-{}-{i}", v.name)))
                        .h(px(26.))
                        .pl(px(34.))
                        .pr(px(10.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|d| d.bg(tok::bg_selected()))
                        .child(div().flex_none().size(px(8.)).rounded(px(2.)).bg(rgb(u.colour)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child(u.name),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .font_family(ui::MONO)
                                .text_color(tok::text_tertiary())
                                .child(u.place),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.go_to_use(canvas, clip, cx))),
                );
            }
            col
        };
        let _ = media;
        div()
            .flex()
            .flex_col()
            .child(row)
            .child(ui::motion::reveal(static_id("vars-uses", &v.name), 0.0, open, move || uses_list))
            .into_any_element()
    }

    /// A use clicked: its clip picked on the timeline and scrolled into view.
    fn go_to_use(&mut self, canvas: Id, clip: Id, cx: &mut Context<Self>) {
        if canvas != self.canvas {
            self.show_canvas(canvas, cx);
        }
        self.pick_only(Some(clip));
        if let Some(c) = self.seq().and_then(|s| s.clip(clip)).cloned() {
            let width = self.lanes_rect().map_or(600.0, |(l, _, r, _)| r - l);
            let x = self.x_of(c.start_ms);
            if x < 0.0 || x > width - 40.0 {
                self.scroll_ms = c.start_ms.saturating_sub(1000) as f32;
            }
        }
        cx.notify();
    }

    fn change_kind(&mut self, name: &str, kind: VariableKind, cx: &mut Context<Self>) {
        let name = name.to_string();
        self.change_project(
            |p| {
                if let Some(v) = p.variables.iter_mut().find(|v| v.name == name)
                    && v.kind != kind
                {
                    v.kind = kind;
                    if kind == VariableKind::Choice && v.choices.is_empty() {
                        v.choices = vec!["One".into(), "Two".into(), "Three".into()];
                    }
                    v.default = default_for(kind, &v.choices);
                    p.values.remove(&name);
                }
            },
            cx,
        );
        self.comp.vars.uses_for = None;
        // now a choice: its choices are typed next
        if kind == VariableKind::Choice {
            self.start_editing_choices(name, cx);
        }
    }

    fn delete_var(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.to_string();
        self.change_project(
            |p| {
                p.variables.retain(|v| v.name != name);
                p.values.remove(&name);
            },
            cx,
        );
        self.comp.vars.uses_for = None;
    }
}
