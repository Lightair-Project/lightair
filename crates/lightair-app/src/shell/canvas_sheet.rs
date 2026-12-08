//! The Add canvas sheet (the + beside the canvas tabs): templates in rows (landscape, vertical,
//! other shapes), each tile drawn to its proportions (a size already added greyed out), and
//! Custom with its width and height; Add in a footer. Every scene gets the new shape, reframed from the main canvas (`add_canvas`).

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Canvas;

use super::StudioWindow;
use crate::ui::{self, tok};

/// A template: its row, its tile's label, the new canvas's name, and its size.
struct Template {
    group: &'static str,
    label: &'static str,
    name: &'static str,
    size: (u32, u32),
}

const fn t(group: &'static str, label: &'static str, name: &'static str, w: u32, h: u32) -> Template {
    Template { group, label, name, size: (w, h) }
}

/// The templates, row by row.
const TEMPLATES: &[Template] = &[
    t("Landscape", "720p", "Landscape 720p", 1280, 720),
    t("Landscape", "1080p", "Landscape", 1920, 1080),
    t("Landscape", "1440p", "Landscape 1440p", 2560, 1440),
    t("Landscape", "4K", "Landscape 4K", 3840, 2160),
    t("Vertical", "720p", "Vertical 720p", 720, 1280),
    t("Vertical", "1080p", "Vertical", 1080, 1920),
    t("Vertical", "1440p", "Vertical 1440p", 1440, 2560),
    t("Vertical", "4K", "Vertical 4K", 2160, 3840),
    t("Other", "Square", "Square", 1080, 1080),
    t("Other", "Portrait 4:5", "Portrait", 1080, 1350),
    t("Other", "4:3", "4:3", 1440, 1080),
    t("Other", "16:10", "16:10", 1920, 1200),
    t("Other", "Ultrawide", "Ultrawide", 2560, 1080),
];

const GROUPS: [&str; 3] = ["Landscape", "Vertical", "Other"];

impl Template {
    fn canvas(&self) -> Canvas {
        Canvas::custom(self.name, self.size.0, self.size.1)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Preset(usize),
    Custom,
}

pub(super) struct CanvasSheet {
    choice: Choice,
    width: Entity<InputState>,
    height: Entity<InputState>,
    error: Option<String>,
}

impl StudioWindow {
    /// Opens the sheet at the first shape not added yet (Custom when all are).
    pub(super) fn open_canvas_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace();
        let has = |f: &Canvas| workspace.canvases.iter().any(|c| c.width == f.width && c.height == f.height);
        // the vertical 1080p first (the usual second canvas), else the first not added yet
        let free = |i: usize| !has(&TEMPLATES[i].canvas());
        let choice =
            std::iter::once(5).chain(0..TEMPLATES.len()).find(|&i| free(i)).map_or(Choice::Custom, Choice::Preset);
        let width = cx.new(|cx| InputState::new(window, cx).placeholder("Width"));
        let height = cx.new(|cx| InputState::new(window, cx).placeholder("Height"));
        self.canvas_sheet = Some(CanvasSheet { choice, width, height, error: None });
        cx.notify();
    }

    pub(super) fn close_canvas_sheet(&mut self, cx: &mut Context<Self>) {
        self.canvas_sheet = None;
        cx.notify();
    }

    /// Adds the chosen shape (Custom: the size typed, checked).
    fn add_from_canvas_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.canvas_sheet else { return };
        let canvas = match sheet.choice {
            Choice::Preset(i) => TEMPLATES[i].canvas(),
            Choice::Custom => {
                let read = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().parse::<u32>().ok();
                match (read(&sheet.width, cx), read(&sheet.height, cx)) {
                    (Some(w), Some(h)) if (16..=7680).contains(&w) && (16..=7680).contains(&h) => {
                        Canvas::custom("Custom", w, h)
                    }
                    _ => {
                        sheet.error = Some("A canvas is 16 to 7680 pixels each way.".into());
                        cx.notify();
                        return;
                    }
                }
            }
        };
        // (add_canvas closes the sheet)
        self.add_canvas(canvas, cx);
    }

    pub(super) fn canvas_sheet_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.canvas_sheet.as_ref()?;
        let workspace = self.studio.read(cx).workspace();
        let has = |w: u32, h: u32| workspace.canvases.iter().any(|c| c.width == w && c.height == h);

        // a tile: the shape's outline to its proportions, its name and size
        let tile = |id: ElementId, glyph: AnyElement, name: String, size: String, chosen: bool, taken: bool| {
            div()
                .id(id)
                .w(px(92.))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .pt_2p5()
                .pb_2()
                .rounded(px(10.))
                .border_1()
                .border_color(if chosen { tok::accent_primary() } else { tok::border() })
                .bg(if chosen { tok::bg_selected() } else { tok::bg_app() })
                .when(!taken, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
                .when(taken, |d| d.opacity(0.45))
                .child(div().size(px(32.)).flex().items_center().justify_center().child(glyph))
                .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(tok::text()).child(name))
                .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(size))
        };
        let outline = |w: u32, h: u32, chosen: bool| {
            let (gw, gh) = if w >= h { (30.0, 30.0 * h as f32 / w as f32) } else { (30.0 * w as f32 / h as f32, 30.0) };
            div()
                .w(px(gw))
                .h(px(gh))
                .rounded(px(3.))
                .border_2()
                .border_color(if chosen { tok::accent_primary() } else { tok::text_secondary() })
                .into_any_element()
        };

        let mut rows: Vec<(&'static str, Div)> =
            GROUPS.iter().map(|g| (*g, div().flex().flex_wrap().gap_2())).collect();
        for (i, f) in TEMPLATES.iter().enumerate() {
            let (w, h) = f.size;
            let taken = has(w, h);
            let chosen = sheet.choice == Choice::Preset(i);
            let el = tile(
                ("canvas-shape", i).into(),
                outline(w, h, chosen),
                f.label.to_string(),
                format!("{w}×{h}"),
                chosen,
                taken,
            );
            let el = if taken {
                el.tooltip(ui::tip("Already added")).into_any_element()
            } else {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(s) = &mut this.canvas_sheet {
                        s.choice = Choice::Preset(i);
                        s.error = None;
                    }
                    cx.notify();
                }))
                .into_any_element()
            };
            if let Some((_, row)) = rows.iter_mut().find(|(g, _)| *g == f.group) {
                *row = std::mem::replace(row, div()).child(el);
            }
        }
        let custom = sheet.choice == Choice::Custom;
        let custom_tile = tile(
            "canvas-shape-custom".into(),
            ui::icon("plus")
                .size(px(20.))
                .text_color(if custom { tok::accent_primary() } else { tok::text_secondary() })
                .into_any_element(),
            "Custom".into(),
            "Any size".into(),
            custom,
            false,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            if let Some(s) = &mut this.canvas_sheet {
                s.choice = Choice::Custom;
                s.error = None;
                let width = s.width.clone();
                width.update(cx, |i, cx| i.focus(window, cx));
            }
            cx.notify();
        }));
        if let Some((_, row)) = rows.last_mut() {
            *row = std::mem::replace(row, div()).child(custom_tile);
        }
        let mut tiles = div().flex().flex_col().gap_3();
        for (group, row) in rows {
            tiles = tiles.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tok::text_tertiary())
                            .child(group.to_uppercase()),
                    )
                    .child(row),
            );
        }

        // Custom's size, eased open under the tiles
        let (width, height) = (sheet.width.clone(), sheet.height.clone());
        let size_row = ui::motion::reveal("canvas-sheet-size", 12., custom, move || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().pr_2().text_color(tok::text_secondary()).child("Size"))
                .child(div().w(px(96.)).child(Input::new(&width).small()))
                .child(div().text_color(tok::text_tertiary()).child("×"))
                .child(div().w(px(96.)).child(Input::new(&height).small()))
                .child(div().text_color(tok::text_tertiary()).child("px"))
        });

        let label = match sheet.choice {
            Choice::Preset(i) => format!("Add {}", TEMPLATES[i].name),
            Choice::Custom => "Add canvas".to_string(),
        };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .px_5()
            .py_3()
            .border_t_1()
            .border_color(tok::border())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(sheet.error.clone().map(|e| div().text_size(px(12.)).text_color(tok::error()).child(e))),
            )
            .child(
                Button::new("canvas-sheet-cancel")
                    .label("Cancel")
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| this.close_canvas_sheet(cx))),
            )
            .child(
                Button::new("canvas-sheet-add")
                    .label(label)
                    .small()
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.add_from_canvas_sheet(cx))),
            );

        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(96.))
                .bg(tok::scrim())
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_canvas_sheet(cx)))
                .child(
                    div()
                        .id("canvas-sheet")
                        .w(px(640.))
                        .flex()
                        .flex_col()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .overflow_hidden()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .p_5()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Add canvas"))
                                        .child(
                                            div()
                                                .id("canvas-sheet-info")
                                                .child(ui::icon("info").size(px(13.)).text_color(tok::text_tertiary()))
                                                .tooltip(ui::tip(
                                                    "Another shape of every scene, reframed from the main canvas, recorded and streamed on its own.",
                                                )),
                                        )
                                        .child(div().flex_1()),
                                )
                                .child(tiles)
                                .child(size_row),
                        )
                        .child(footer),
                )
                .into_any_element(),
        )
    }
}
