//! The Packages panel (plans/packages-panel.md): what's installed and the catalogs, each as a
//! grid of cards with the package's pictures; a package's own page with its widgets' previews,
//! Add all (every widget, in one group named after the package), its permissions and helper;
//! installing from files (Install…, or dropped on the window), each after a plain prompt saying
//! what it adds, its size and where it's from, and from a catalog in one click when it asks for
//! nothing; and the open show's packages, with a notice when some aren't installed.

use std::cell::Cell;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::Button;
use gpui_kit::component::dock::PanelEvent;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Effect, Id, Layout, Object, Source};
use lightair_packages::{Conflict, Kind, Mismatch, Missing, MissingReason, PackageId};
use semver::Version;
use serde_json::{Value, json};

use super::StudioWindow;
use super::assets::{Asset, AssetKind, Placement};
use crate::packages::{self as pk, Item, Use};

pub(crate) mod catalog_ui;
mod helper_ui;
mod installed_ui;
use crate::studio::Studio;
use crate::ui::{self, tok};

/// The window's packages state: the Export sheet while it's open, and the package files a drop
/// just installed (so the window's own drop handler doesn't install them again).
#[derive(Default)]
pub(super) struct PackagesUi {
    pub(super) export: Option<super::package_export::ExportSheet>,
    last_drop: Option<(Vec<PathBuf>, Instant)>,
    /// The full-access question while it's open (catalog_ui.rs).
    pub(super) full_access: Option<catalog_ui::FullAccessAsk>,
    /// A running package's request for optional permissions, with which ones are ticked.
    pub(super) permission_ask: Option<(crate::permission_ask::Request, Vec<bool>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Installed,
    Catalog,
}

/// What the panel shows: a tab's grid, an installed package's page, or a catalog listing's.
#[derive(Clone, PartialEq, Eq)]
enum View {
    List,
    Package(PackageId),
    Offer { catalog: String, id: String },
}

/// The filters above a grid: a few shelves the kinds fall on.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Shelf {
    Widgets,
    Scenes,
    Looks,
    Sounds,
    Media,
    Plugins,
}

impl Shelf {
    const ALL: [Shelf; 6] = [Shelf::Widgets, Shelf::Scenes, Shelf::Looks, Shelf::Sounds, Shelf::Media, Shelf::Plugins];

    fn of(kind: &Kind) -> Option<Shelf> {
        Some(match kind {
            Kind::Widget => Shelf::Widgets,
            Kind::Template => Shelf::Scenes,
            Kind::Look
            | Kind::Transition
            | Kind::EffectPreset
            | Kind::Theme
            | Kind::Lut
            | Kind::ShaderEffect
            | Kind::ShaderTransition
            | Kind::ShaderSource
            | Kind::WasmEffect => Shelf::Looks,
            Kind::Sound => Shelf::Sounds,
            Kind::Media | Kind::Avatar | Kind::Font | Kind::WasmSource => Shelf::Media,
            Kind::Recipe | Kind::Extension | Kind::Helper => Shelf::Plugins,
            Kind::Other(_) => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Shelf::Widgets => "Widgets",
            Shelf::Scenes => "Scenes",
            Shelf::Looks => "Looks",
            Shelf::Sounds => "Sounds",
            Shelf::Media => "Media",
            Shelf::Plugins => "Plugins",
        }
    }
}

/// The open show's packages, as last checked.
#[derive(Default)]
struct ShowCheck {
    dir: Option<PathBuf>,
    generation: u64,
    /// What its `packages.json` lists.
    needed: BTreeSet<PackageId>,
    missing: Vec<Missing>,
    mismatched: Vec<Mismatch>,
    conflicts: Vec<Conflict>,
}

pub(crate) struct PackagesPanel {
    shell: WeakEntity<StudioWindow>,
    studio: Entity<Studio>,
    focus: FocusHandle,
    tab: Tab,
    view: View,
    /// Each tab's filter (`None`: everything).
    shelf: [Option<Shelf>; 2],
    show: ShowCheck,
    /// Packages something in the show comes from, and the show they were looked for in (looked
    /// at again only when the show changes).
    used: (Option<std::sync::Weak<lightair_model::Workspace>>, BTreeSet<PackageId>),
    /// Each tab's search.
    search_installed: Entity<InputState>,
    search_catalog: Entity<InputState>,
    /// The Catalogs sheet: open, and a catalog's address to add.
    catalogs_open: bool,
    catalog_url: Entity<InputState>,
    /// A helper's text or number setting being edited: the field, and which (package, key).
    helper_edit: Entity<InputState>,
    helper_editing: Option<(String, String)>,
    /// On a package's page: the widgets ticked (by their place among its widgets).
    ticked: BTreeSet<usize>,
    /// On a listing's page: the picture shown, and what the listing's newest version asks for.
    picture: usize,
    asked: Option<((String, String), Result<crate::catalogs::Asked, String>)>,
    /// Catalog packages being installed from this panel.
    installing: HashSet<String>,
    /// The panel's width as last drawn: the grids fit as many columns as it holds.
    width: Rc<Cell<f32>>,
    /// Where the grid or page is scrolled (a page opens at its top).
    scroll: ScrollHandle,
    /// Which tab the toolbar's pill is under (0 or 1), sliding as the tab changes.
    pill: crate::ui::motion::Eased,
}

/// A copy started by a check or screenshot hook (test copies only): no prompts.
fn unattended() -> bool {
    crate::secrets::open_hook().is_some()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A sentence with a capital first letter.
fn sentence(text: &str) -> String {
    let mut c = text.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// A missing package's line: its version, size and source when the show's lock knows them, and
/// why it can't be used when it's installed but unusable.
fn missing_detail(m: &Missing) -> String {
    let mut parts = Vec::new();
    match &m.locked {
        Some(l) => {
            parts.push(l.version.to_string());
            if let Some(size) = l.size {
                parts.push(pk::size(size));
            }
            parts.push(pk::source_label(&l.source));
        }
        None => parts.push(m.range.to_string()),
    }
    match &m.reason {
        MissingReason::NotInstalled => {}
        MissingReason::NoMatchingVersion { installed } => {
            let list: Vec<String> = installed.iter().map(|v| v.to_string()).collect();
            parts.push(format!("{} installed", list.join(", ")));
        }
        MissingReason::NotForThisPlatform => parts.push("not for this computer".into()),
        MissingReason::NotUsable(problems) => {
            if let Some(p) = problems.first() {
                parts.push(p.to_string());
            }
        }
    }
    parts.join(" · ")
}

/// Choices side by side in one well (a segmented control)...
fn segments() -> Div {
    div().relative().flex().flex_none().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(tok::bg_app())
}

/// A segment's width: equal, so the pill under the chosen one can slide between them.
const SEGMENT_W: f32 = 76.;

/// The pill under the chosen segment, `at` segments along (it slides as `at` eases).
fn segment_pill(at: f32) -> Div {
    div()
        .absolute()
        .top(px(2.))
        .left(px(2. + at * (SEGMENT_W + 2.)))
        .w(px(SEGMENT_W))
        .h(px(24.))
        .rounded(px(5.))
        .bg(tok::bg_selected())
}

/// ...and one of them.
fn segment(id: &'static str, text: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(SEGMENT_W))
        .h(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .when(on, |d| d.text_color(tok::text()).font_weight(FontWeight::MEDIUM))
        .when(!on, |d| d.cursor_pointer().text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text())))
        .child(text)
}

/// A filter's pill.
fn filter_chip(id: impl Into<ElementId>, text: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(22.))
        .px(px(9.))
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .when(on, |d| d.bg(tok::text()).border_color(tok::text()).text_color(tok::text_inverse()))
        .when(!on, |d| {
            d.border_color(tok::border())
                .text_color(tok::text_secondary())
                .cursor_pointer()
                .hover(|d| d.text_color(tok::text()).border_color(tok::border_strong()))
        })
        .child(text)
}

/// A small grey label beside a name ("In this show").
fn tag(text: &'static str, dot: Option<Hsla>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .px_1p5()
        .h(px(16.))
        .rounded(px(4.))
        .bg(tok::bg_selected())
        .text_size(px(10.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(tok::text_secondary())
        .children(dot.map(|c| div().size(px(6.)).rounded_full().bg(c)))
        .child(text)
}

/// A section's heading on a package's page ("WIDGETS 10").
fn section(title: &'static str, count: Option<usize>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .px_3()
        .pt(px(18.))
        .pb_2()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(tok::text_secondary())
        .child(title)
        .children(
            count.map(|n| div().font_weight(FontWeight::MEDIUM).text_color(tok::text_tertiary()).child(n.to_string())),
        )
}

/// A picture in a 16:9 frame (a cover), or the package's kind icon while there's none.
fn cover_frame(picture: Option<PathBuf>, icon: &'static str, dim: bool) -> Div {
    div()
        .relative()
        .w_full()
        .aspect_ratio(16. / 9.)
        .rounded(px(6.))
        .overflow_hidden()
        .bg(tok::bg_canvas_well())
        .border_1()
        .border_color(tok::wash_faint())
        .flex()
        .items_center()
        .justify_center()
        .child(match picture {
            Some(p) => {
                img(p).size_full().object_fit(ObjectFit::Cover).when(dim, |i| i.opacity(0.35)).into_any_element()
            }
            None => ui::icon(icon).size(px(28.)).text_color(tok::text_tertiary()).into_any_element(),
        })
}

/// One row of a page's About list.
fn fact(key: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap_2()
        .min_h(px(20.))
        .text_size(px(12.))
        .child(div().flex_none().w(px(84.)).text_color(tok::text_tertiary()).child(key))
        .child(div().flex_1().min_w_0().text_color(tok::text()).child(value.into()))
}

/// The big white button of a page (one per page).
fn primary(id: &'static str, icon: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .h(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(6.))
        .bg(tok::accent_primary())
        .text_color(tok::text_inverse())
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|d| d.bg(tok::accent_primary_hover()))
        .active(|d| d.bg(tok::accent_primary_active()))
        .child(ui::icon(icon).size(px(15.)).text_color(tok::text_inverse()))
        .child(label.into())
}

/// A notice on a page or above a grid: an icon, one line, and its action.
fn notice(colour: Hsla, icon: &'static str, line: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .mx_3()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(tok::bg_raised())
        .border_1()
        .border_color(colour.opacity(0.35))
        .text_size(px(12.))
        .child(ui::icon(icon).size(px(14.)).text_color(colour))
        .child(div().flex_1().min_w_0().child(line))
}

impl PackagesPanel {
    pub(super) fn new(
        shell: Entity<StudioWindow>,
        studio: Entity<Studio>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // another show opened, or packages installed or removed: the show checked again; drawn
        // again only when the workspace changed (the studio also notifies for clocks and meters)
        let mut seen = 0u64;
        cx.observe_in(&studio, window, move |this, studio, window, cx| {
            this.check_show(window, cx);
            let now = studio.read(cx).workspace_changes();
            if now != seen {
                seen = now;
                cx.notify();
            }
        })
        .detach();
        cx.defer_in(window, |this, window, cx| this.check_show(window, cx));
        let search = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let s = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe_in(&s, window, |_, _, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    cx.notify();
                }
            })
            .detach();
            s
        };
        let search_installed = search("Search installed", window, cx);
        let search_catalog = search("Search the catalog", window, cx);
        let catalog_url = cx.new(|cx| InputState::new(window, cx).placeholder("A catalog's address (https://…)"));
        let helper_edit = cx.new(|cx| InputState::new(window, cx));
        // catalogs fetched, packages installed or withdrawn, pictures ready: drawn again; the
        // widget previews stepped while the panel is open
        cx.spawn(async move |this, cx| {
            let mut seen = (0, 0, 0);
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let now = (
                    crate::catalogs::generation(),
                    pk::generation() + crate::helpers_host::generation(),
                    crate::package_pictures::generation(),
                );
                let alive = this.update(cx, |this, cx| {
                    crate::package_pictures::pump(&this.studio, cx);
                    if now != seen {
                        seen = now;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        PackagesPanel {
            search_installed,
            search_catalog,
            catalogs_open: false,
            catalog_url,
            helper_edit,
            helper_editing: None,
            shell: shell.downgrade(),
            studio,
            focus: cx.focus_handle(),
            tab: Tab::Installed,
            view: View::List,
            shelf: [None, None],
            show: ShowCheck::default(),
            used: (None, BTreeSet::new()),
            ticked: BTreeSet::new(),
            picture: 0,
            asked: None,
            installing: HashSet::new(),
            width: Rc::new(Cell::new(440.)),
            scroll: ScrollHandle::new(),
            pill: crate::ui::motion::Eased::new(0.0),
        }
    }

    /// How many columns of cards at least `least` wide fit across the panel.
    fn columns(&self, least: f32) -> u16 {
        let gap = 12.;
        (((self.width.get() - 24. + gap) / (least + gap)).floor() as u16).clamp(1, 8)
    }

    /// Measures the panel as it's drawn; a new width draws it again with the grids refitted.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (cell, me) = (self.width.clone(), cx.entity().downgrade());
        canvas(
            move |bounds, _, cx| {
                let w = f32::from(bounds.size.width);
                if (w - cell.get()).abs() > 1. {
                    cell.set(w);
                    cx.defer(move |cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |_, cx| cx.notify());
                        }
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// Shows an installed package's page (after it's installed).
    pub(super) fn reveal(&mut self, id: PackageId, cx: &mut Context<Self>) {
        self.tab = Tab::Installed;
        self.open_package(id, cx);
    }

    fn open_package(&mut self, id: PackageId, cx: &mut Context<Self>) {
        self.view = View::Package(id);
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.ticked.clear();
        cx.notify();
    }

    fn open_offer(&mut self, catalog: String, id: String, cx: &mut Context<Self>) {
        self.view = View::Offer { catalog, id };
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.picture = 0;
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.view = View::List;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.ticked.clear();
        cx.notify();
    }

    /// A catalog install this panel started has finished (or failed).
    pub(super) fn installed_one(&mut self, id: &str, cx: &mut Context<Self>) {
        self.installing.remove(id);
        cx.notify();
    }

    /// Resolves the open show's packages when the show or the store changed; when another show
    /// was opened and some of its packages aren't installed, says so.
    fn check_show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.studio.read(cx).workspace_dir();
        let generation = pk::generation();
        if self.show.dir == dir && self.show.generation == generation {
            return;
        }
        let opened = self.show.dir != dir;
        let mut check = ShowCheck { dir: dir.clone(), generation, ..Default::default() };
        if let Some((project, res)) = dir.as_deref().and_then(pk::check_show) {
            check.needed = project.requirements.packages.keys().cloned().collect();
            check.missing = res.missing;
            check.mismatched = res.mismatched;
            check.conflicts = res.conflicts;
        }
        self.show = check;
        self.used.0 = None;
        if !opened || self.show.missing.is_empty() || unattended() {
            return;
        }
        let n = self.show.missing.len();
        let title = if n == 1 {
            "This show uses a package that isn't installed".to_string()
        } else {
            format!("This show uses {n} packages that aren't installed")
        };
        let mut lines: Vec<String> =
            self.show.missing.iter().take(8).map(|m| format!("{} {}", m.id, missing_detail(m))).collect();
        if n > 8 {
            lines.push(format!("and {} more", n - 8));
        }
        let detail = lines.join("\n");
        // a show exported with its packages carries them: offered first
        let wanted: Vec<(PackageId, Option<Version>)> =
            self.show.missing.iter().map(|m| (m.id.clone(), m.locked.as_ref().map(|l| l.version.clone()))).collect();
        let bundled = dir.as_deref().map(|d| pk::bundled_for(d, &wanted)).unwrap_or_default();
        let buttons: &[&str] = if bundled.is_empty() {
            &["Show packages", "Not now"]
        } else {
            &["Install from this show", "Show packages", "Not now"]
        };
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), buttons, cx);
        let shell = self.shell.clone();
        let offset = usize::from(!bundled.is_empty());
        cx.spawn_in(window, async move |_, cx| {
            let choice = answer.await;
            let _ = cx.update(|window, cx| {
                let Some(s) = shell.upgrade() else { return };
                if offset == 1 && choice == Ok(0) {
                    // each through the install screen and its checks, as a dropped file
                    s.update(cx, |w, cx| w.install_package_paths(bundled, window, cx));
                } else if choice == Ok(offset) {
                    s.update(cx, |w, cx| w.show_packages_panel(window, cx));
                }
            });
        })
        .detach();
    }

    /// What in the show comes from a package (looked at again when the show changes).
    fn used(&mut self, cx: &App) -> BTreeSet<PackageId> {
        let workspace = self.studio.read(cx).workspace().clone();
        if self.used.0.as_ref().is_none_or(|w| !std::ptr::eq(w.as_ptr(), std::sync::Arc::as_ptr(&workspace))) {
            self.used = (Some(std::sync::Arc::downgrade(&workspace)), pk::used_by(&workspace).into_keys().collect());
        }
        self.used.1.clone()
    }

    fn with_shell(&self, cx: &mut App, f: impl FnOnce(&mut StudioWindow, &mut Context<StudioWindow>)) {
        if let Some(s) = self.shell.upgrade() {
            s.update(cx, f);
        }
    }

    /// Wide enough for the filters and the updates line to share the toolbar's row.
    fn wide(&self) -> bool {
        self.width.get() >= 900.
    }

    /// The grid's bar: the two tabs, the tab's search, what a wide panel puts beside it (its
    /// filters, the updates), and the + menu.
    fn toolbar(&self, inline: Option<Div>, cx: &mut Context<Self>) -> Div {
        let tab = |id: &'static str, label: &'static str, t: Tab, cx: &mut Context<Self>| {
            segment(id, label, self.tab == t).on_click(cx.listener(move |this, _, _, cx| {
                this.tab = t;
                this.back(cx);
            }))
        };
        let search = if self.tab == Tab::Installed { &self.search_installed } else { &self.search_catalog };
        let me = cx.entity().downgrade();
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pt(px(10.))
            .pb_2()
            .child(
                segments()
                    .child(segment_pill(self.pill.value(std::time::Instant::now())))
                    .child(tab("pkg-tab-installed", "Installed", Tab::Installed, cx))
                    .child(tab("pkg-tab-catalog", "Catalog", Tab::Catalog, cx)),
            )
            .child(
                div().flex_1().min_w_0().when(inline.is_some(), |d| d.max_w(px(420.))).child(
                    gpui_kit::component::input::Input::new(search)
                        .small()
                        .cleanable(true)
                        .prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary())),
                ),
            )
            .children(inline.map(|d| d.flex_1().min_w_0().ml_1p5()))
            .child(
                Button::new("pkg-more")
                    .icon(ui::icon("plus"))
                    .small()
                    .outline()
                    .tooltip("Install from a file, or add a catalog")
                    .dropdown_menu(move |menu, _, _| {
                        let (a, b) = (me.clone(), me.clone());
                        menu.item(PopupMenuItem::new("Install from a file…").icon(ui::icon("file")).on_click(
                            move |_, window, cx| {
                                if let Some(p) = a.upgrade() {
                                    p.update(cx, |p, cx| p.with_shell(cx, |w, cx| w.pick_package_files(window, cx)));
                                }
                            },
                        ))
                        .item(PopupMenuItem::new("Catalogs…").icon(ui::icon("link")).on_click(move |_, _, cx| {
                            if let Some(p) = b.upgrade() {
                                p.update(cx, |p, cx| {
                                    p.catalogs_open = true;
                                    cx.notify();
                                });
                            }
                        }))
                        .separator()
                        .item(
                            PopupMenuItem::new("Check for updates")
                                .icon(ui::icon("refresh-cw"))
                                .on_click(|_, _, _| crate::catalogs::refresh_now()),
                        )
                        .item(
                            PopupMenuItem::new(if cfg!(target_os = "macos") {
                                "Show packages in Finder"
                            } else {
                                "Show packages in Explorer"
                            })
                            .icon(ui::icon("folder-open"))
                            .on_click(|_, _, cx| {
                                if let Some(store) = pk::store() {
                                    cx.reveal_path(store.root());
                                }
                            }),
                        )
                    }),
            )
    }

    /// The filters for the shelves the grid's packages fall on (none when there's one or none).
    fn filters(&self, present: &BTreeSet<Shelf>, inline: bool, cx: &mut Context<Self>) -> Option<Div> {
        if present.len() < 2 {
            return None;
        }
        let slot = self.tab as usize;
        let current = self.shelf[slot];
        let mut row = div().flex().flex_wrap().gap_1p5().when(!inline, |d| d.px_3().pb(px(10.)));
        row = row.child(filter_chip("pkg-shelf-all", "All", current.is_none()).on_click(cx.listener(
            move |this, _, _, cx| {
                this.shelf[slot] = None;
                cx.notify();
            },
        )));
        for (i, s) in Shelf::ALL.iter().copied().enumerate().filter(|(_, s)| present.contains(s)) {
            row = row.child(filter_chip(("pkg-shelf", i), s.label(), current == Some(s)).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.shelf[slot] = Some(s);
                    cx.notify();
                },
            )));
        }
        Some(row)
    }

    /// A page's top: its pictures above its name and action, or beside them when the panel is
    /// wide (a short dock along the bottom).
    fn page_head(&self, pictures: Option<Div>, title: Div, actions: Div) -> Div {
        let side = self.width.get() >= 680.;
        let head =
            div().flex().flex_col().flex_1().min_w_0().when(side, |d| d.max_w(px(580.))).child(title).child(if side {
                actions.max_w(px(380.))
            } else {
                actions
            });
        match pictures {
            Some(p) if side => {
                div().flex().items_start().pl_3().child(div().flex_none().w(px(300.)).child(p)).child(head.mt(px(-12.)))
            }
            Some(p) => div().flex().flex_col().child(div().px_3().child(p)).child(head),
            None => head,
        }
    }

    /// A page's way back to its grid.
    fn back_row(&self, to: &'static str, cx: &mut Context<Self>) -> Div {
        div().flex().items_center().px_2().py_2().child(
            div()
                .id("pkg-back")
                .flex()
                .items_center()
                .gap(px(2.))
                .h(px(24.))
                .pl(px(2.))
                .pr_1p5()
                .rounded(px(6.))
                .text_size(px(12.))
                .text_color(tok::text_secondary())
                .cursor_pointer()
                .hover(|d| d.text_color(tok::text()).bg(tok::bg_raised()))
                .on_click(cx.listener(|this, _, _, cx| this.back(cx)))
                .child(ui::icon("chevron-left").size(px(16.)))
                .child(to),
        )
    }

    /// The show's packages that can't be used here, in one line (the list behind its ⓘ).
    fn show_notice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = &self.show;
        if s.missing.is_empty() && s.mismatched.is_empty() && s.conflicts.is_empty() {
            return None;
        }
        let line = match s.missing.as_slice() {
            [] => "This show's packages need attention".to_string(),
            [one] => format!("This show needs {}", pk::display_name(one.id.as_str())),
            many => format!("This show needs {} packages", many.len()),
        };
        let mut details = Vec::new();
        for m in &s.missing {
            details.push(format!("{} {}", m.id, missing_detail(m)));
        }
        for m in &s.mismatched {
            details.push(format!("{} {}: differs from the copy this show was saved with", m.id, m.version));
        }
        for c in &s.conflicts {
            let by = c.required_by.as_ref().map(|b| format!(" (for {b})")).unwrap_or_default();
            details.push(format!("{}: {} is installed, {} is needed{by}", c.id, c.picked, c.range));
        }
        let (count, bytes) = self.missing_size();
        if count > 0 {
            details.push(format!("{} to download", pk::size(bytes)));
        }
        let from_catalogs = self.missing_from_catalogs();
        Some(
            notice(tok::warn(), "triangle-alert", div().truncate().child(line))
                .child(ui::info("pkg-show-about", details.join("\n")))
                .when(!s.missing.is_empty(), |d| {
                    if from_catalogs.is_empty() {
                        d.child(
                            Button::new("pkg-install-missing")
                                .label("Install from a file…")
                                .xsmall()
                                .outline()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.with_shell(cx, |w, cx| w.pick_package_files(window, cx))
                                })),
                        )
                    } else {
                        d.child(
                            Button::new("pkg-install-missing-catalog").label("Install").xsmall().outline().on_click(
                                cx.listener(move |this, _, window, cx| {
                                    for (catalog, id, version) in from_catalogs.clone() {
                                        this.installing.insert(id.clone());
                                        this.with_shell(cx, |w, cx| {
                                            w.install_from_catalog(Some(catalog), id, Some(version), false, window, cx)
                                        });
                                    }
                                }),
                            ),
                        )
                    }
                }),
        )
    }

    /// The total size of the missing packages the show's lock knows the size of, and how many.
    fn missing_size(&self) -> (usize, u64) {
        let sizes: Vec<u64> = self.show.missing.iter().filter_map(|m| m.locked.as_ref()?.size).collect();
        (sizes.len(), sizes.iter().sum())
    }

    /// Removes a package (every version) or one version of it, after asking.
    #[allow(clippy::too_many_arguments)]
    fn remove(
        &mut self,
        id: PackageId,
        version: Option<Version>,
        name: &str,
        size: u64,
        in_show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = match &version {
            Some(v) => format!("Remove {name} {v}?"),
            None => format!("Remove {name}?"),
        };
        let detail = if in_show {
            "This show uses it: what comes from it will be missing until it's installed again.".to_string()
        } else if size > 0 {
            format!("{} is deleted from this computer.", pk::size(size))
        } else {
            "It's deleted from this computer.".to_string()
        };
        let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &["Remove", "Cancel"], cx);
        let studio = self.studio.clone();
        let name = name.to_string();
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let (task_id, task_version) = (id.clone(), version.clone());
            let result =
                cx.background_executor().spawn(async move { pk::remove(&task_id, task_version.as_ref()) }).await;
            let _ = this.update(cx, |this, cx| {
                // the page of a package that's gone: back to the grid
                if this.view == View::Package(id.clone()) && !pk::by_package().iter().any(|v| v[0].id() == &id) {
                    this.view = View::List;
                }
                let note = match result {
                    Ok(()) => format!("Removed {name}"),
                    Err(e) => format!("Couldn't remove {name}: {e}"),
                };
                studio.update(cx, |s, cx| {
                    s.issue = Some(note.into());
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Remove unused packages: the show stops listing packages nothing in it comes from.
    fn remove_unused(&mut self, cx: &mut Context<Self>) {
        let (dir, workspace) = {
            let studio = self.studio.read(cx);
            (studio.workspace_dir(), studio.workspace().clone())
        };
        let Some(dir) = dir else { return };
        let note = match pk::remove_unused(&dir, &workspace) {
            Ok(0) => "This show uses every package it lists".to_string(),
            Ok(1) => "Removed 1 unused package from this show".to_string(),
            Ok(n) => format!("Removed {n} unused packages from this show"),
            Err(e) => format!("Couldn't update this show's packages: {e}"),
        };
        // checked again
        self.show.generation = 0;
        self.studio.update(cx, |s, cx| {
            s.issue = Some(note.into());
            cx.notify();
        });
    }
}

impl Render for PackagesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.pill.toward(if self.tab == Tab::Installed { 0.0 } else { 1.0 }, now);
        if self.pill.moving(now) {
            window.request_animation_frame();
        }
        // a tab's grid, or a page
        let swap = |_: String, content: AnyElement| {
            div().flex().flex_col().flex_1().min_h_0().child(content).into_any_element()
        };
        let body = match self.view.clone() {
            View::List => {
                let (inline, grid) = match self.tab {
                    Tab::Installed => self.installed_tab(cx),
                    Tab::Catalog => self.catalog_tab(cx),
                };
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.toolbar(inline, cx))
                    .child(swap(format!("pkg-grid-{}", self.tab as usize), grid.into_any_element()))
                    .into_any_element()
            }
            View::Package(id) => {
                let page = self.package_page(&id, cx);
                swap(format!("pkg-page-{}", id.as_str()), page)
            }
            View::Offer { catalog, id } => {
                let page = self.offer_page(&catalog, &id, cx);
                swap(format!("pkg-offer-{catalog}-{id}"), page)
            }
        };
        div()
            .id("packages-panel")
            .group("packages-panel")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(tok::bg_panel())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                let paths = paths.paths().to_vec();
                this.with_shell(cx, |w, cx| w.install_package_paths(paths, window, cx));
            }))
            .child(self.measure(cx))
            .child(body)
            .children(self.catalogs_open.then(|| self.catalogs_sheet(cx)))
            // a file dragged over the panel: where it goes
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .right(px(8.))
                    .bottom(px(8.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2p5()
                    .rounded(px(10.))
                    .border_1()
                    .border_dashed()
                    .border_color(tok::text_secondary())
                    .bg(tok::bg_app().opacity(0.85))
                    .invisible()
                    .group_drag_over::<ExternalPaths>("packages-panel", |s| s.visible())
                    .child(ui::icon("download").size(px(28.)).text_color(tok::text()))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child("Drop to install")),
            )
    }
}

impl gpui_kit::component::dock::BasePanel for PackagesPanel {
    fn panel_name(&self) -> &'static str {
        "packages"
    }
}

impl gpui_kit::component::dock::Panel for PackagesPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }

    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::panel_title("package", "Packages")
    }

    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }

    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for PackagesPanel {}

impl Focusable for PackagesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Where each of `sizes` sits on a `canvas`-sized canvas so none overlaps: in rows, tallest
/// first, at their own size scaled down together until they fit inside a margin. Returns each
/// one's box (x, y, w, h) in the order given.
pub(crate) fn pack(sizes: &[(f32, f32)], canvas: (f32, f32)) -> Vec<(f32, f32, f32, f32)> {
    let (cw, ch) = canvas;
    let margin = (cw.min(ch) * 0.04).max(8.0);
    let gap = margin * 0.6;
    let (room_w, room_h) = ((cw - 2.0 * margin).max(1.0), (ch - 2.0 * margin).max(1.0));
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|a, b| sizes[*b].1.total_cmp(&sizes[*a].1));
    let mut scale = 1.0f32;
    loop {
        let mut boxes = vec![(0.0, 0.0, 0.0, 0.0); sizes.len()];
        let (mut x, mut y, mut row_h, mut widest) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for &i in &order {
            let (w, h) = (sizes[i].0 * scale, sizes[i].1 * scale);
            if x > 0.0 && x + w > room_w {
                y += row_h + gap;
                x = 0.0;
                row_h = 0.0;
            }
            boxes[i] = (x, y, w, h);
            x += w + gap;
            row_h = row_h.max(h);
            widest = widest.max(x - gap);
        }
        let tall = y + row_h;
        if (tall <= room_h && widest <= room_w) || scale < 0.05 {
            // the block in the middle of the canvas
            let (ox, oy) = ((cw - widest) / 2.0, (ch - tall) / 2.0);
            return boxes.into_iter().map(|(x, y, w, h)| (ox + x, oy + y, w, h)).collect();
        }
        scale *= 0.92;
    }
}

/// Where widgets sit on a `canvas`-sized canvas by a package's own layout (`layout` its canvas,
/// `places` each widget's top-left there, `None` for one it doesn't place): the layout's canvas
/// scaled to fit this one (the same both ways) and centred, each widget at its own size times
/// that scale, moved back inside the canvas where it would stick out. One without a place goes
/// in the middle. Returns each one's box (x, y, w, h) in the order given.
pub(crate) fn place(
    places: &[Option<(f32, f32)>],
    sizes: &[(f32, f32)],
    layout: (f32, f32),
    canvas: (f32, f32),
) -> Vec<(f32, f32, f32, f32)> {
    let (cw, ch) = canvas;
    let s = (cw / layout.0).min(ch / layout.1);
    let (ox, oy) = ((cw - layout.0 * s) / 2.0, (ch - layout.1 * s) / 2.0);
    places
        .iter()
        .zip(sizes)
        .map(|(at, &(w, h))| {
            let (w, h) = (w * s, h * s);
            let (x, y) = match at {
                Some((x, y)) => (ox + x * s, oy + y * s),
                None => ((cw - w) / 2.0, (ch - h) / 2.0),
            };
            (x.min(cw - w).max(0.0), y.min(ch - h).max(0.0), w, h)
        })
        .collect()
}

/// `value`'s strings that name a file beside `base` (a template's media, written relative to
/// its `scene.json`) made absolute, so the show points at the installed files.
fn absolutise(value: &mut Value, base: &Path) {
    match value {
        Value::String(s) => {
            let rel = Path::new(s.as_str());
            if !s.is_empty()
                && !s.contains("://")
                && rel.is_relative()
                && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))
                && base.join(rel).is_file()
            {
                *s = base.join(rel).to_string_lossy().into_owned();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| absolutise(v, base)),
        Value::Object(m) => m.values_mut().for_each(|v| absolutise(v, base)),
        _ => {}
    }
}

impl StudioWindow {
    fn package_note(&self, note: impl Into<SharedString>, cx: &mut Context<Self>) {
        let note = note.into();
        tracing::info!(target: "packages", "{note}");
        self.studio.update(cx, |s, cx| {
            s.issue = Some(note);
            cx.notify();
        });
    }

    fn packages_panel(&self) -> Option<Entity<PackagesPanel>> {
        self.dock_panels.as_ref().map(|p| p.packages.clone())
    }

    /// Brings the Packages panel forward where it is, or in a window of its own.
    pub(super) fn show_packages_panel(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.show_panel("packages", cx);
    }

    /// Install…: asks for package files and folders, then installs them.
    pub(super) fn pick_package_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Install".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.install_package_paths(paths, window, cx));
        })
        .detach();
    }

    /// From files dropped on the window: installs the packages among them and returns the rest.
    pub(super) fn take_package_drop(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<PathBuf> {
        let (packages, rest): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.iter().cloned().partition(|p| pk::is_package_path(p));
        if !packages.is_empty() {
            self.packages.last_drop = Some((packages.clone(), Instant::now()));
            self.install_package_paths(packages, window, cx);
        }
        rest
    }

    /// Files dropped anywhere on the window: the packages among them are installed (unless the
    /// panel or place they were dropped on just took them).
    pub(super) fn drop_on_window(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        let packages: Vec<PathBuf> = paths.iter().filter(|p| pk::is_package_path(p)).cloned().collect();
        if packages.is_empty() {
            return;
        }
        if let Some((taken, at)) = &self.packages.last_drop
            && at.elapsed() < Duration::from_secs(2)
            && packages.iter().all(|p| taken.contains(p))
        {
            return;
        }
        self.packages.last_drop = Some((packages.clone(), Instant::now()));
        self.install_package_paths(packages, window, cx);
    }

    /// Installs each package after a prompt saying what it adds, its size and where it's from.
    /// Nothing is downloaded: everything comes from the files given.
    pub(super) fn install_package_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| pk::is_package_path(p)).collect();
        if paths.is_empty() {
            self.package_note("That isn't a Lightair package (.airpkg, a package folder or .lwidget)", cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let mut last: Option<PackageId> = None;
            for path in paths {
                let shown = file_name(&path);
                let task_path = path.clone();
                let read = cx.background_executor().spawn(async move { pk::prepare(&task_path) }).await;
                let prepared = match read {
                    Ok(p) => p,
                    Err(e) => {
                        let title = format!("“{shown}” can't be installed");
                        let detail = sentence(&e);
                        let answer = this.update_in(cx, |_, window, cx| {
                            window.prompt(PromptLevel::Critical, &title, Some(&detail), &["OK"], cx)
                        });
                        if let Ok(answer) = answer {
                            let _ = answer.await;
                        }
                        continue;
                    }
                };
                if let Some(id) = StudioWindow::confirm_and_install(&this, cx, prepared).await {
                    last = Some(id);
                }
            }
            // the panel, showing what came in
            if let Some(id) = last {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.show_packages_panel(window, cx);
                    if let Some(panel) = this.packages_panel() {
                        panel.update(cx, |p, cx| p.reveal(id, cx));
                    }
                });
            }
        })
        .detach();
    }

    /// Uses one content entry of an installed package where its kind lives.
    pub(super) fn use_package_item(
        &mut self,
        id: &PackageId,
        version: &Version,
        item: &Item,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &item.how {
            Use::Widget(dir) => self.add_widget_from_package(dir, &item.name, id, version, None, window, cx),
            Use::Scene(file) => self.add_scene_from_package(file, id, version, cx),
            Use::Place(files) => {
                let assets: Vec<Asset> =
                    files.iter().map(|p| Asset { kind: AssetKind::of(p), path: p.clone() }).collect();
                self.place_assets(&assets, Placement::Centre, cx);
            }
            Use::Sounds(files) => {
                crate::show_panel::add_pads(&self.studio, files, cx);
                self.package_note(format!("Added {} to the soundboard", item.name), cx);
            }
            Use::Lut(file) => self.add_lut_from_package(file, &item.name, cx),
            Use::Recipe(file) => self.add_recipe_from_package(file, cx),
            Use::Later | Use::Empty => {}
        }
    }

    /// Adds a package's widget to the scene, its code copied in and the source marked as from
    /// the package (so the show records it).
    #[allow(clippy::too_many_arguments)]
    fn add_widget_from_package(
        &mut self,
        dir: &Path,
        name: &str,
        id: &PackageId,
        version: &Version,
        overlay: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // its code, the built-in it's a skin of (if its manifest says), and its folder for its
        // own fonts, pictures and sounds
        let instance = match lightair_widgets::from_package(dir) {
            Ok(i) => i,
            Err(e) => return self.package_note(format!("Couldn't read the widget {name}: {e}"), cx),
        };
        let (w, h) = pk::widget_size(dir).unwrap_or((800, 600));
        let mut settings = json!({"url": instance.address(), "width": w, "height": h, "fps": 30, "widget": instance});
        settings[pk::MARK] = pk::mark(id, version);
        // a script plugin's overlay: its page and the script exchange messages
        if let Some(overlay) = overlay {
            settings["lightair_overlay"] = json!({"package": id.as_str(), "overlay": overlay});
        }
        self.add_placed_object(name, lightair_host::web::KIND, settings, (w as f32, h as f32), (0.5, 0.5), true, cx);
        if self.add_object.is_some() {
            self.close_add_object(window, cx);
        }
    }

    /// Add Object › Widgets › From packages: the `index`th of the packages' widgets.
    pub(super) fn add_package_widget(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(w) = pk::widgets().get(index).cloned() else { return };
        self.add_widget_from_package(&w.dir, w.name, &w.id, &w.version, w.overlay.as_deref(), window, cx);
    }

    /// Adds an installed package's widgets (`only`: those, by their place among its widgets;
    /// `None`: every one). Several go in one group named after the package. With the package's
    /// own layout (`layout.json`, a widget pack's overview) they sit where it places them,
    /// scaled to each canvas and stacked as it draws them (the last in front); Add all puts in
    /// any it doesn't place hidden, and a choice that has one it doesn't place is laid out as
    /// without a layout: each at its own size, so none overlaps (scaled down together to fit
    /// each canvas). One is added as Add does.
    pub(super) fn add_package_widgets(
        &mut self,
        id: &PackageId,
        only: Option<&BTreeSet<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let usable = pk::by_package()
            .into_iter()
            .find(|v| v[0].id() == id)
            .and_then(|v| v.into_iter().find(|i| pk::problems(i).is_empty()));
        let Some(package) = usable else {
            return self.package_note("That package can't be used here", cx);
        };
        let version = package.version().clone();
        let widgets: Vec<(String, PathBuf)> = pk::items(&package)
            .into_iter()
            .filter_map(|item| match item.how {
                Use::Widget(dir) => Some((item.name, dir)),
                _ => None,
            })
            .enumerate()
            .filter(|(i, _)| only.is_none_or(|o| o.contains(i)))
            .map(|(_, w)| w)
            .collect();
        if let [(name, dir)] = widgets.as_slice() {
            return self.add_widget_from_package(dir, name, id, &version, None, window, cx);
        }
        if widgets.is_empty() {
            return;
        }
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let Some(scene) = studio.selected_scene else {
            return self.package_note("Choose a scene first", cx);
        };
        let mut sources = Vec::new();
        for (name, dir) in &widgets {
            let instance = match lightair_widgets::from_package(dir) {
                Ok(i) => i,
                Err(e) => {
                    tracing::warn!(widget = name, "couldn't read a package widget: {e}");
                    continue;
                }
            };
            let (w, h) = pk::widget_size(dir).unwrap_or((800, 600));
            let mut settings =
                json!({"url": instance.address(), "width": w, "height": h, "fps": 30, "widget": instance});
            settings[pk::MARK] = pk::mark(id, &version);
            let folder = dir.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            sources.push((Source::new(name, lightair_host::web::KIND, settings), (w as f32, h as f32), folder));
        }
        if sources.is_empty() {
            return self.package_note(format!("Couldn't read {}'s widgets", package.manifest.name), cx);
        }
        let sizes: Vec<(f32, f32)> = sources.iter().map(|(_, s, _)| *s).collect();
        // the package's own layout, for Add all or a choice it places every one of
        let layout = pk::widget_layout(&package).and_then(|l| {
            let places: Vec<Option<(f32, f32)>> = sources.iter().map(|(_, _, f)| l.places.get(f).copied()).collect();
            let placed = places.iter().filter(|p| p.is_some()).count();
            (placed > 0 && (only.is_none() || placed == places.len())).then_some((l.canvas, places))
        });
        // the group's pivot at each canvas's middle; its widgets around it
        let mut pivots = Vec::new();
        let mut layouts: Vec<Vec<(Id, Layout)>> = vec![Vec::new(); sources.len()];
        for c in &workspace.canvases {
            let (cw, ch) = (c.width as f32, c.height as f32);
            let (px_, py_) = (cw / 2.0, ch / 2.0);
            pivots.push((c.id, (px_, py_)));
            let boxes = match &layout {
                Some((canvas, places)) => place(places, &sizes, *canvas, (cw, ch)),
                None => pack(&sizes, (cw, ch)),
            };
            for (k, (x, y, w, h)) in boxes.into_iter().enumerate() {
                let mut l = Layout::boxed(x - px_, y - py_, w, h);
                l.visible = layout.as_ref().is_none_or(|(_, places)| places[k].is_some());
                layouts[k].push((c.id, l));
            }
        }
        let group = Object::empty(&package.manifest.name, pivots);
        let gid = group.id;
        let mut commands = Vec::new();
        let mut objects = Vec::new();
        let mut tracks = Vec::new();
        for ((source, _, _), layouts) in sources.into_iter().zip(layouts) {
            objects.push(Object::new(&source.name, source.id, layouts).under(gid));
            // a page plays sound of its own (alerts): a mixer track, as Add gives it
            tracks.push(lightair_model::Track::new(&source.name, source.id));
            commands.push(Command::AddSource { source });
        }
        let n = objects.len();
        commands.push(Command::AddObject { scene, object: group, index: None });
        // the first widget at the top of the Hierarchy (in front), the rest below it in order;
        // by a layout, the last in front, as the overview draws them
        if layout.is_none() {
            objects.reverse();
        }
        commands.extend(objects.into_iter().map(|object| Command::AddObject { scene, object, index: None }));
        commands.extend(tracks.into_iter().map(|track| Command::AddTrack { track, index: None }));
        let name = package.manifest.name.clone();
        self.exec(Command::Batch { label: format!("Add {name}"), commands }, cx);
        self.select_object(Some(gid), cx);
        self.package_note(format!("Added {n} widgets in {name}"), cx);
    }

    /// Adds a package's template as a new scene after the selected one: its media from the
    /// installed package, its sources marked as from the package.
    fn add_scene_from_package(&mut self, file: &Path, id: &PackageId, version: &Version, cx: &mut Context<Self>) {
        let read = std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
        let Some(mut value) = read else {
            return self.package_note("That template couldn't be read", cx);
        };
        if let Some(base) = file.parent() {
            absolutise(&mut value, base);
        }
        let Ok(mut saved) = serde_json::from_value::<lightair_model::SceneAsset>(value) else {
            return self.package_note("That template couldn't be read", cx);
        };
        for source in &mut saved.clip.sources {
            if source.settings.is_object() {
                source.settings[pk::MARK] = pk::mark(id, version);
            }
        }
        let studio = self.studio.read(cx);
        let workspace = studio.workspace().clone();
        let index = studio.selected_scene.and_then(|s| workspace.scene_index(s)).map(|i| i + 1);
        let (commands, scene) = saved.add(&workspace, index);
        self.exec(Command::Batch { label: format!("Add scene {}", saved.name), commands }, cx);
        self.studio.update(cx, |s, cx| {
            s.select_scene(scene);
            cx.notify();
        });
    }

    /// Puts a package's LUT on the selected object, as a LUT effect.
    fn add_lut_from_package(&mut self, file: &Path, name: &str, cx: &mut Context<Self>) {
        let source = {
            let studio = self.studio.read(cx);
            let workspace = studio.workspace();
            studio
                .selected_scene
                .and_then(|s| workspace.scene(s))
                .and_then(|scene| studio.selected_object.and_then(|o| scene.object(o)))
                .and_then(|o| o.source)
        };
        let Some(source) = source else {
            return self.package_note("Select an object for the LUT first", cx);
        };
        let mut effect = lightair_model::catalog::def("clut_filter")
            .map(|d| d.create())
            .unwrap_or_else(|| Effect::new("LUT", "clut_filter", json!({"clut_amount": 1.0})));
        effect.name = name.to_string();
        effect.settings["image_path"] = json!(file.to_string_lossy());
        self.exec(Command::AddSourceEffect { source, effect, index: None }, cx);
    }

    /// Adds a package's automation to Automations, switched off (its steps are looked over
    /// before it's switched on).
    fn add_recipe_from_package(&mut self, file: &Path, cx: &mut Context<Self>) {
        let read =
            std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<lightair_automation::Automation>(&b).ok());
        let Some(mut automation) = read else {
            return self.package_note("That automation couldn't be read", cx);
        };
        automation.id = lightair_automation::new_id();
        automation.enabled = false;
        let name = automation.name.clone();
        self.automations.set(automation);
        self.package_note(format!("Added {name} to Automations, switched off"), cx);
    }
}
