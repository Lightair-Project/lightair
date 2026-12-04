//! The Packages panel's Installed tab (a grid of cards, each with the package's picture and Add
//! all on hover) and an installed package's page: its picture, Add all, its widgets' previews to
//! add one by one or ticked together, its other contents, the update waiting for it, its
//! permissions and helper, and what it is (plans/packages-panel.md).

use std::collections::BTreeSet;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_packages::{Installed, PackageId, Permission};

use super::{PackagesPanel, Shelf, Tab, View, cover_frame, fact, notice, primary, section, sentence, tag};
use crate::catalogs;
use crate::package_pictures as pics;
use crate::packages::{self as pk, Item, Use};
use crate::ui::{self, tok};

/// The shelves a package's contents fall on.
fn shelves(p: &Installed) -> BTreeSet<Shelf> {
    p.manifest.contents.iter().filter_map(|c| Shelf::of(&c.kind)).collect()
}

/// How many widgets a package holds.
fn widget_count(p: &Installed) -> usize {
    p.manifest.contents.iter().filter(|c| c.kind == lightair_packages::Kind::Widget).count()
}

/// The icon a package without pictures shows.
fn package_icon(p: &Installed) -> &'static str {
    match p.manifest.contents.first() {
        Some(c) if p.manifest.contents.iter().all(|d| d.kind == c.kind) => pk::kind_icon(&c.kind),
        _ => "package",
    }
}

impl PackagesPanel {
    pub(super) fn installed_tab(&mut self, cx: &mut Context<Self>) -> (Option<Div>, AnyElement) {
        let groups = pk::by_package();
        let used = self.used(cx);
        let mut notice_row = self.show_notice(cx);
        if groups.is_empty() {
            return (
                None,
                div()
                    .id("pkg-list")
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(notice_row.map(|n| n.mb_2()))
                    .child(self.empty_installed(cx))
                    .into_any_element(),
            );
        }
        let query = self.search_installed.read(cx).value().trim().to_lowercase();
        let present: BTreeSet<Shelf> = groups.iter().flat_map(|v| shelves(&v[0])).collect();
        let shelf = self.shelf[Tab::Installed as usize].filter(|s| present.contains(s));
        let updates = catalogs::updates();
        let mut grid = div().grid().grid_cols(self.columns(190.)).gap_x_3().gap_y(px(14.)).px_3().pt_2().pb_3();
        let mut shown = 0;
        for (i, versions) in groups.iter().enumerate() {
            let p = &versions[0];
            let m = &p.manifest;
            if shelf.is_some_and(|s| !shelves(p).contains(&s)) {
                continue;
            }
            if !query.is_empty()
                && ![&m.name, &m.description, &m.author, &m.id.to_string()]
                    .iter()
                    .any(|t| t.to_lowercase().contains(&query))
            {
                continue;
            }
            shown += 1;
            let in_show = used.contains(p.id()) || self.show.needed.contains(p.id());
            let update = updates.iter().any(|u| u.id == p.id().as_str());
            grid = grid.child(self.card(i, p, in_show, update, cx));
        }
        let wide = self.wide();
        let filters = self.filters(&present, wide, cx);
        let updates_line =
            (!updates.is_empty()).then(|| {
                let n = updates.len();
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(div().size(px(6.)).rounded_full().bg(tok::info()))
                    .child(if n == 1 { "1 update".to_string() } else { format!("{n} updates") })
                    .child(Button::new("pkg-update-all").label("Update all").xsmall().ghost().on_click(
                        cx.listener(|this, _, window, cx| this.with_shell(cx, |w, cx| w.update_all(window, cx))),
                    ))
            });
        let mut list =
            div().id("pkg-list").track_scroll(&self.scroll).flex().flex_col().flex_1().min_h_0().overflow_y_scroll();
        let inline = if wide {
            (filters.is_some() || updates_line.is_some()).then(|| {
                div().flex().items_center().gap_3().children(filters).child(div().flex_1()).children(updates_line)
            })
        } else {
            list = list
                .children(filters)
                .children(notice_row.take())
                .children(updates_line.map(|line| line.mx_3().mt_1p5().pl(px(10.))));
            None
        };
        list = list.children(notice_row);
        if shown == 0 {
            list = list.child(
                div()
                    .p_6()
                    .text_center()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("Nothing installed matches"),
            );
        } else {
            list = list.child(grid);
        }
        (inline, list.into_any_element())
    }

    /// Nothing installed: the catalog, a file, and a few packages from the catalog to start with.
    fn empty_installed(&self, cx: &mut Context<Self>) -> Div {
        let offers: Vec<catalogs::Offer> = catalogs::offers().into_iter().take(3).collect();
        let mut picks = div().grid().grid_cols(3).gap_2().px_3().max_w(px(560.));
        for (i, o) in offers.iter().enumerate() {
            let picture = o.listing.previews.first().and_then(|u| pics::catalog_picture(u));
            let (catalog, id) = (o.catalog_url.clone(), o.id.clone());
            picks = picks.child(
                div()
                    .id(("pkg-start", i))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = Tab::Catalog;
                        this.open_offer(catalog.clone(), id.clone(), cx);
                    }))
                    .child(cover_frame(picture, "package", false))
                    .child(div().truncate().text_size(px(12.)).child(o.listing.name.clone())),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .pt(px(40.))
                    .pb(px(28.))
                    .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("No packages yet"))
                    .child(
                        div()
                            .max_w_full()
                            .text_center()
                            .text_size(px(12.))
                            .text_color(tok::text_secondary())
                            .child("Widgets, scenes and sounds made for Lightair"),
                    )
                    .child(div().w(px(200.)).flex().child(
                        primary("pkg-browse", "store", "Browse the catalog").on_click(cx.listener(|this, _, _, cx| {
                            this.tab = Tab::Catalog;
                            this.view = View::List;
                            cx.notify();
                        })),
                    ))
                    .child(Button::new("pkg-empty-file").label("Install from a file…").small().ghost().on_click(
                        cx.listener(|this, _, window, cx| {
                            this.with_shell(cx, |w, cx| w.pick_package_files(window, cx))
                        }),
                    )),
            )
            .when(!offers.is_empty(), |d| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::text_secondary())
                        .child("IN THE CATALOG"),
                )
                .child(picks)
            })
    }

    fn card(&self, i: usize, p: &Installed, in_show: bool, update: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let m = &p.manifest;
        let mut problems = pk::problems(p);
        if let Some(reason) = catalogs::revoked_reason(m.id.as_str(), &m.version) {
            problems.insert(0, format!("Withdrawn: {reason}"));
        }
        let usable = problems.is_empty();
        let widgets = widget_count(p);
        let id = p.id().clone();
        let add_id = id.clone();
        let running = crate::helpers_host::status(id.as_str()).is_some_and(|s| s.ready);
        let line: AnyElement = match problems.first() {
            Some(problem) => div()
                .flex()
                .items_center()
                .gap_1()
                .min_w_0()
                .text_color(tok::warn())
                .child(ui::icon("triangle-alert").size(px(11.)))
                .child(div().truncate().child(sentence(problem)))
                .into_any_element(),
            None => div()
                .flex()
                .items_center()
                .gap_1p5()
                .min_w_0()
                .when(running, |d| d.child(div().size(px(6.)).rounded_full().bg(tok::ok())).child("Running"))
                .when(!running, |d| d.child(div().truncate().child(m.summary())))
                .when(in_show, |d| d.child(tag("In this show", Some(tok::ok()))))
                .into_any_element(),
        };
        div()
            .id(("pkg-card", i))
            .group("pkg-card")
            .flex()
            .flex_col()
            .gap(px(7.))
            .min_w_0()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_package(id.clone(), cx)))
            .child(
                cover_frame(pics::cover(p), package_icon(p), !usable)
                    .group_hover("pkg-card", |s| s.border_color(tok::text()))
                    .when(update && usable, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .right(px(6.))
                                .h(px(18.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .rounded_full()
                                .bg(tok::info())
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::text_inverse())
                                .child("Update"),
                        )
                    })
                    // on hover: every widget in one click
                    .when(usable && widgets > 1, |d| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui_kit::black().opacity(0.55))
                                .invisible()
                                .group_hover("pkg-card", |s| s.visible())
                                .child(
                                    div()
                                        .id(("pkg-card-add", i))
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .h(px(26.))
                                        .px_2p5()
                                        .rounded(px(6.))
                                        .bg(tok::accent_primary())
                                        .hover(|d| d.bg(tok::accent_primary_hover()))
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tok::text_inverse())
                                        .tooltip(ui::tip(format!("Adds every widget, in one group named {}", m.name)))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            let id = add_id.clone();
                                            this.with_shell(cx, |w, cx| w.add_package_widgets(&id, None, window, cx));
                                        }))
                                        .child(ui::icon("plus").size(px(13.)).text_color(tok::text_inverse()))
                                        .child("Add all"),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if usable { tok::text() } else { tok::text_secondary() })
                            .child(m.name.clone()),
                    )
                    .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child(line)),
            )
    }

    /// An installed package's page.
    pub(super) fn package_page(&mut self, id: &PackageId, cx: &mut Context<Self>) -> AnyElement {
        let Some(versions) = pk::by_package().into_iter().find(|v| v[0].id() == id) else {
            self.view = View::List;
            return div().into_any_element();
        };
        let p = versions[0].clone();
        let m = p.manifest.clone();
        let used = self.used(cx);
        let in_show = used.contains(p.id()) || self.show.needed.contains(p.id());
        let mut problems = pk::problems(&p);
        if let Some(reason) = catalogs::revoked_reason(m.id.as_str(), &m.version) {
            problems.insert(0, format!("Withdrawn and switched off: {reason}"));
        }
        let usable = problems.is_empty();
        let items = pk::items(&p);
        let widgets: Vec<(String, std::path::PathBuf)> = items
            .iter()
            .filter_map(|it| match &it.how {
                Use::Widget(dir) => Some((it.name.clone(), dir.clone())),
                _ => None,
            })
            .collect();
        let others: Vec<(usize, Item)> =
            items.iter().cloned().enumerate().filter(|(_, it)| !matches!(it.how, Use::Widget(_))).collect();
        let listing = pics::listing_of(id.as_str());
        let hero =
            listing.as_ref().and_then(|o| o.listing.previews.first().cloned()).and_then(|u| pics::catalog_picture(&u));
        let update = catalogs::updates().into_iter().find(|u| u.id == id.as_str());

        let mut page = div()
            .id("pkg-page")
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .pb_4();
        page = page.child(self.back_row("Installed", cx));
        // the name, and what it is
        let title = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .pt_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(m.name.clone()),
                    )
                    .when(in_show, |d| d.child(tag("In this show", Some(tok::ok())))),
            )
            .when(!m.description.is_empty(), |d| {
                d.child(
                    div()
                        .id("pkg-description")
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(tok::text_secondary())
                        .line_clamp(2)
                        .text_ellipsis()
                        .tooltip(ui::tip(m.description.clone()))
                        .child(m.description.clone()),
                )
            });
        // its action: every widget (or the ticked ones), and the ⋯ menu
        let (menu_id, menu_name, menu_path, size) = (p.id().clone(), m.name.clone(), p.path.clone(), p.record.size);
        let menu_versions: Vec<semver::Version> = versions.iter().map(|v| v.version().clone()).collect();
        let me = cx.entity().downgrade();
        let more = Button::new("pkg-page-more").icon(ui::icon("ellipsis")).outline().tooltip("More").dropdown_menu(
            move |menu, _, _| {
                let mut menu = menu.item(
                    PopupMenuItem::new(if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Explorer" })
                        .icon(ui::icon("folder-open"))
                        .on_click({
                            let path = menu_path.clone();
                            move |_, _, cx| cx.reveal_path(&path)
                        }),
                );
                {
                    let me = me.clone();
                    menu = menu.item(
                        PopupMenuItem::new("Remove unused from this show").icon(ui::icon("package-minus")).on_click(
                            move |_, _, cx| {
                                if let Some(p) = me.upgrade() {
                                    p.update(cx, |p, cx| p.remove_unused(cx));
                                }
                            },
                        ),
                    );
                }
                menu = menu.separator();
                if menu_versions.len() > 1 {
                    for v in &menu_versions {
                        let (me, id, name, v) = (me.clone(), menu_id.clone(), menu_name.clone(), v.clone());
                        menu = menu.item(PopupMenuItem::new(format!("Remove {v}…")).icon(ui::icon("trash")).on_click(
                            move |_, window, cx| {
                                if let Some(p) = me.upgrade() {
                                    p.update(cx, |p, cx| {
                                        p.remove(id.clone(), Some(v.clone()), &name, 0, in_show, window, cx)
                                    });
                                }
                            },
                        ));
                    }
                } else {
                    let (me, id, name) = (me.clone(), menu_id.clone(), menu_name.clone());
                    menu = menu.item(PopupMenuItem::new("Remove…").icon(ui::icon("trash")).on_click(
                        move |_, window, cx| {
                            if let Some(p) = me.upgrade() {
                                p.update(cx, |p, cx| p.remove(id.clone(), None, &name, size, in_show, window, cx));
                            }
                        },
                    ));
                }
                menu
            },
        );
        let add_id = p.id().clone();
        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pt_3()
            .when(usable && widgets.len() > 1, |d| {
                d.child(
                    primary("pkg-add-all", "plus", "Add all to scene")
                        .tooltip(ui::tip(format!("Adds every widget, in one group named {}", m.name)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let id = add_id.clone();
                            this.with_shell(cx, |w, cx| w.add_package_widgets(&id, None, window, cx));
                        })),
                )
            })
            .when(!(usable && widgets.len() > 1), |d| d.child(div().flex_1()))
            .child(more);
        page = page.child(self.page_head(
            hero.map(|h| cover_frame(Some(h), "package", !usable).rounded(px(8.))),
            title,
            actions,
        ));
        if let Some(problem) = problems.first() {
            page = page.child(div().pt_3().child(notice(tok::warn(), "triangle-alert", sentence(problem))));
        }
        if let Some(u) = update {
            let asks: Vec<String> = u
                .added_permissions
                .iter()
                .map(|q| Permission::parse(q).map_or_else(|_| q.clone(), |q| q.describe()))
                .collect();
            let (catalog, uid, newer) = (u.catalog_url.clone(), u.id.clone(), u.newer.clone());
            page = page.child(
                div().pt_3().child(
                    notice(
                        if asks.is_empty() { tok::info() } else { tok::warn() },
                        "refresh-cw",
                        div().flex().flex_col().gap(px(3.)).child(format!("Version {} is out", u.newer)).when(
                            !asks.is_empty(),
                            |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(tok::warn())
                                        .child(format!("Also asks to: {}", asks.join(", "))),
                                )
                            },
                        ),
                    )
                    .child(
                        Button::new("pkg-page-update").label("Update").xsmall().outline().on_click(cx.listener(
                            move |this, _, window, cx| {
                                let (catalog, uid, newer) = (catalog.clone(), uid.clone(), newer.clone());
                                this.installing.insert(uid.clone());
                                this.with_shell(cx, |w, cx| {
                                    w.install_from_catalog(Some(catalog), uid, Some(newer), false, window, cx)
                                });
                            },
                        )),
                    ),
                ),
            );
        }
        // its widgets, each with its own preview
        if !widgets.is_empty() {
            page = page.child(
                section("WIDGETS", Some(widgets.len()))
                    .child(div().flex_1())
                    .child(ui::info("pkg-widgets-about", "Click one to add it, or tick several and add them together")),
            );
            let mut grid = div().grid().grid_cols(self.columns(120.).min(8)).gap_x(px(10.)).gap_y_3().px_3();
            for (j, (name, dir)) in widgets.iter().enumerate() {
                grid = grid.child(self.widget_tile(j, &p, name, dir, usable, cx));
            }
            page = page.child(grid);
        }
        // the rest of what it holds, each where its kind lives
        if !others.is_empty() {
            page = page.child(section(if widgets.is_empty() { "CONTENTS" } else { "ALSO" }, None));
            for (j, item) in others {
                page = page.child(self.item_row(j, &p, &item, usable, cx));
            }
        }
        page = page.children(self.permissions(&p, cx));
        if let Some(helper) = self.helper_section(0, &p, cx) {
            page = page.child(section("RUNNING", None)).child(helper);
        }
        // what it is
        let mut about = div().flex().flex_col().gap_1p5().px_3().max_w(px(680.));
        about = about.child(fact("Version", m.version.to_string()));
        if versions.len() > 1 {
            let others: Vec<String> = versions[1..].iter().map(|v| v.version().to_string()).collect();
            about = about.child(fact("Also kept", others.join(", ")));
        }
        about = about.child(fact("Size", pk::size(p.record.size)));
        about = about.child(fact("From", pk::source_label(&p.record.source)));
        if !m.author.is_empty() {
            about = about.child(fact("By", m.author.clone()));
        }
        if !m.licence.is_empty() {
            about = about.child(fact("Licence", m.licence.replace(" AND ", " and ").replace(" OR ", " or ")));
        }
        page = page.child(section("ABOUT", None)).child(about);

        let ticked = self.ticked.len();
        let pid = p.id().clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(page)
            // several ticked: added together
            .when(ticked > 0, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py(px(10.))
                        .border_t_1()
                        .border_color(tok::border())
                        .bg(tok::bg_panel())
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child(format!("{ticked} ticked")),
                        )
                        .child(Button::new("pkg-ticked-clear").label("Clear").small().ghost().on_click(cx.listener(
                            |this, _, _, cx| {
                                this.ticked.clear();
                                cx.notify();
                            },
                        )))
                        .child(
                            Button::new("pkg-ticked-add")
                                .label(format!("Add {ticked} to scene"))
                                .small()
                                .primary()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let only = std::mem::take(&mut this.ticked);
                                    let id = pid.clone();
                                    this.with_shell(cx, |w, cx| w.add_package_widgets(&id, Some(&only), window, cx));
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    /// A widget on its package's page: its preview (click adds it; the circle ticks it), its name.
    fn widget_tile(
        &self,
        j: usize,
        p: &Installed,
        name: &str,
        dir: &std::path::Path,
        usable: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let picture = pics::widget_picture(p.id(), p.version(), dir);
        let on = self.ticked.contains(&j);
        let (id, version, dir_owned, name_owned) =
            (p.id().clone(), p.version().clone(), dir.to_path_buf(), name.to_string());
        div()
            .id(("pkg-widget", j))
            .group("pkg-widget")
            .flex()
            .flex_col()
            .gap(px(5.))
            .min_w_0()
            .when(usable, |d| d.cursor_pointer())
            .when(usable, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| {
                    let (dir, name, id, version) = (dir_owned.clone(), name_owned.clone(), id.clone(), version.clone());
                    this.with_shell(cx, |w, cx| {
                        w.add_widget_from_package(&dir, &name, &id, &version, None, window, cx)
                    });
                }))
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .aspect_ratio(4. / 3.)
                    .rounded(px(6.))
                    .overflow_hidden()
                    .bg(tok::bg_canvas_well())
                    .border_1()
                    .when(on, |d| d.border_color(tok::text()))
                    .when(!on, |d| {
                        d.border_color(tok::wash_faint())
                            .group_hover("pkg-widget", |s| s.border_color(tok::text_secondary()))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match picture {
                        Some(path) => div()
                            .size_full()
                            .p(px(6.))
                            .child(img(path).size_full().object_fit(ObjectFit::Contain))
                            .into_any_element(),
                        None => ui::icon("puzzle").size(px(20.)).text_color(tok::text_tertiary()).into_any_element(),
                    })
                    .when(usable, |d| {
                        d.child(
                            div()
                                .id(("pkg-widget-tick", j))
                                .absolute()
                                .top(px(5.))
                                .left(px(5.))
                                .size(px(18.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(on, |d| d.bg(tok::text()))
                                .when(!on, |d| {
                                    d.border_1()
                                        .border_color(tok::text())
                                        .bg(gpui_kit::black().opacity(0.4))
                                        .invisible()
                                        .group_hover("pkg-widget", |s| s.visible())
                                })
                                .tooltip(ui::tip("Tick to add several together"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !this.ticked.remove(&j) {
                                        this.ticked.insert(j);
                                    }
                                    cx.notify();
                                }))
                                .when(on, |d| d.child(ui::icon("check").size(px(11.)).text_color(tok::text_inverse()))),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(5.))
                                .bottom(px(5.))
                                .h(px(20.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .rounded(px(5.))
                                .bg(tok::accent_primary())
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tok::text_inverse())
                                .invisible()
                                .group_hover("pkg-widget", |s| s.visible())
                                .child(ui::icon("plus").size(px(11.)).text_color(tok::text_inverse()))
                                .child("Add"),
                        )
                    }),
            )
            .child(div().truncate().text_size(px(12.)).text_color(tok::text()).child(name.to_string()))
    }

    /// One of a package's other contents, with what can be done with it.
    fn item_row(&self, j: usize, p: &Installed, item: &Item, usable: bool, cx: &mut Context<Self>) -> Div {
        let (id, version) = (p.id().clone(), p.version().clone());
        let action: AnyElement = match (&item.how, usable) {
            (Use::Later, _) => div()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(11.))
                .text_color(tok::text_tertiary())
                .child("Kept for later")
                .child(ui::info(
                    ("pkg-later", j),
                    "Installed and kept with your shows. This version of Lightair doesn't use this kind of package.",
                ))
                .into_any_element(),
            (Use::Empty, _) => {
                div().text_size(px(11.)).text_color(tok::text_tertiary()).child("Nothing to use").into_any_element()
            }
            (_, false) => div().into_any_element(),
            (how, true) => {
                let (label, tip) = match how {
                    Use::Scene(_) => ("Add scene", "Adds it as a new scene"),
                    Use::Place(files) if files.len() > 1 => ("Add", "Adds them to the scene"),
                    Use::Place(_) => ("Add", "Adds it to the scene"),
                    Use::Sounds(_) => ("Add to soundboard", "Each sound a pad"),
                    Use::Lut(_) => ("Add to selected", "A LUT effect on the selected object"),
                    Use::Recipe(_) => ("Add to automations", "Added switched off, to look over first"),
                    Use::Widget(_) | Use::Later | Use::Empty => ("Add", ""),
                };
                let item = item.clone();
                Button::new(("pkg-use", j))
                    .label(label)
                    .xsmall()
                    .outline()
                    .tooltip(tip)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let (id, version, item) = (id.clone(), version.clone(), item.clone());
                        this.with_shell(cx, |w, cx| w.use_package_item(&id, &version, &item, window, cx));
                    }))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .items_center()
            .gap_2p5()
            .min_h(px(34.))
            .px_3()
            .child(
                div()
                    .flex_none()
                    .size(px(28.))
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ui::icon(pk::kind_icon(&item.kind)).size(px(15.)).text_color(tok::text_secondary())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(px(12.5)).text_color(tok::text()).child(item.name.clone()))
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(pk::kind_label(&item.kind))),
            )
            .child(div().flex_none().child(action))
    }

    /// An installed package's permissions: each in plain words with its switch (green while it's
    /// allowed), and those it may ask for while it runs.
    pub(super) fn permissions(&self, p: &Installed, cx: &mut Context<Self>) -> Option<Div> {
        let declared = &p.manifest.permissions;
        let optional = &p.manifest.optional_permissions;
        if declared.is_empty() && optional.is_empty() {
            return None;
        }
        let id = p.id().as_str().to_string();
        let taken = crate::grants::revoked(&id);
        let held = crate::grants::optional_granted(&id);
        let mut list = div().flex().flex_col().child(section("PERMISSIONS", None));
        let row = |label: String, dim: bool| {
            div().flex().items_center().gap_2().min_h(px(34.)).px_3().border_t_1().border_color(tok::bg_raised()).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(if dim { tok::text_secondary() } else { tok::text() })
                    .child(label),
            )
        };
        for (j, perm) in declared.iter().enumerate() {
            let words = Permission::parse(perm).map_or_else(|_| perm.clone(), |q| q.describe());
            let on = !taken.contains(perm);
            let (id, perm) = (id.clone(), perm.clone());
            list = list.child(row(sentence(&words), !on).child(
                Switch::new(("pkg-perm", j)).checked(on).small().color(tok::ok()).on_click(cx.listener(
                    move |_, checked: &bool, _, cx| {
                        if *checked {
                            crate::grants::grant(&id, &perm);
                        } else {
                            crate::grants::revoke(&id, &perm);
                        }
                        cx.notify();
                    },
                )),
            ));
        }
        for (j, perm) in optional.iter().enumerate() {
            let words = Permission::parse(perm).map_or_else(|_| perm.clone(), |q| q.describe());
            let on = held.contains(perm);
            let (id, perm) = (id.clone(), perm.clone());
            list = list.child(row(sentence(&words), !on).child(if on {
                Switch::new(("pkg-opt-perm", j))
                    .checked(true)
                    .small()
                    .color(tok::ok())
                    .on_click(cx.listener(move |_, _: &bool, _, cx| {
                        crate::grants::release_optional(&id, std::slice::from_ref(&perm));
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child("Asks when needed")
                    .child(ui::info(
                        ("pkg-opt-about", j),
                        "It asks for this while it runs, when you turn on a feature that needs it",
                    ))
                    .into_any_element()
            }));
        }
        Some(list)
    }
}
