//! Add › Scene: another scene shown inside this one as one object (`lightair_model::nested`).
//! The sheet's step lists the scenes that can go here: not this one, and none that shows it.

use gpui_kit::*;
use lightair_model::Id;

use super::StudioWindow;
use crate::ui::ScrollY;
use crate::ui::{self, tok};

impl StudioWindow {
    /// The scenes the selected scene may show, as rows to click.
    pub(super) fn scenes_step(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace();
        let here = studio.selected_scene;
        let q = query.trim().to_lowercase();
        let rows: Vec<(Id, String)> = workspace
            .scenes
            .iter()
            .filter(|s| here.is_some_and(|h| workspace.can_nest(h, s.id)))
            .filter(|s| q.is_empty() || s.name.to_lowercase().contains(&q))
            .map(|s| (s.id, s.name.clone()))
            .collect();
        let mut list = div()
            .id("add-object-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .p_3()
            .gap(px(4.))
            .scroll_y("add-object-list");
        if rows.is_empty() {
            list = list.child(
                div().p_3().text_size(px(12.)).text_color(tok::text_tertiary()).child("No other scene can go here"),
            );
        }
        for (i, (id, name)) in rows.into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("nest-scene", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(40.))
                    .px_3()
                    .rounded(px(8.))
                    .bg(tok::bg_raised())
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(ui::icon("layout-dashboard").size(px(15.)).text_color(tok::text_secondary()))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(name))
                    .on_click(cx.listener(move |this, _, window, cx| this.add_scene_source(id, window, cx))),
            );
        }
        list.into_any_element()
    }

    /// Adds `scene` to the selected scene as an object the size of the canvas.
    pub(super) fn add_scene_source(&mut self, scene: Id, window: &mut Window, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let workspace = studio.workspace();
        let Some(here) = studio.selected_scene else { return };
        if !workspace.can_nest(here, scene) {
            return;
        }
        let name = workspace.scene(scene).map(|s| s.name.clone()).unwrap_or_else(|| "Scene".into());
        let canvas = workspace.primary_canvas();
        let size = (canvas.width as f32, canvas.height as f32);
        self.add_placed_object(&name, lightair_model::nested::KIND, lightair_model::nested::settings(scene), size, (0.5, 0.5), false, cx);
        self.close_add_object(window, cx);
    }
}
