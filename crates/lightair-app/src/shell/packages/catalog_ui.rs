//! The Packages panel's Catalog and Updates tabs, each installed package's permissions, adding
//! and removing community catalogs, and installing from a catalog (or a `lightair://` link)
//! through the one install screen (plugins.md §3.5–3.8, §4.8).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input as TextInput;
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_packages::{Installed, Permission};
use std::time::{Duration, Instant};

use super::{PackagesPanel, Tab, View, file_name, sentence};
use crate::catalogs::{self, Offer};
use crate::links::Link;
use crate::packages::{self as pk, Prepared};
use crate::shell::StudioWindow;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// The install screen's title and text: what it adds, what it may do (one line each, new ones
/// marked), and where it's from.
pub(crate) fn install_screen(p: &Prepared) -> (String, String) {
    let title = format!("Install “{}” {}?", p.name, p.version);
    let mut detail = format!("Adds {}.", p.summary);
    let lines = p.permission_lines();
    if lines.is_empty() {
        detail.push_str("\n\nIt asks for no permissions.");
    } else {
        detail.push_str("\n\nIt can:");
        for l in lines {
            detail.push_str(&format!("\n• {l}"));
        }
    }
    let later = p.optional_lines();
    if !later.is_empty() {
        detail.push_str("\n\nMay ask later for (only when you turn a feature on, and you decide then):");
        for l in later {
            detail.push_str(&format!("\n• {l}"));
        }
    }
    let mut facts = vec![p.origin.line(), pk::size(p.size)];
    if matches!(p.origin, pk::Origin::File | pk::Origin::Folder) {
        facts.push(format!("from {}", file_name(&p.path)));
    }
    if !p.licence.is_empty() {
        facts.push(p.licence.clone());
    }
    if !p.author.is_empty() {
        facts.push(format!("by {}", p.author));
    }
    detail.push_str(&format!("\n\n{}", facts.join(" · ")));
    (title, detail)
}

/// The second question for a package that runs with full access: its own, worded as strongly
/// as the design asks (plugins.md §4.12).
pub(crate) fn full_access_screen(p: &Prepared) -> (String, String) {
    let mut detail = "This plugin runs like any app you install: it can read your files, use the network and \
                      your devices. Lightair can't limit or watch what it does."
        .to_string();
    if !p.origin.is_lightair() {
        detail.push_str("\n\nIt isn't checked by Lightair.");
    }
    (format!("Give “{}” full access?", p.name), detail)
}

/// How long "Give full access" stays unavailable after the question opens: time to read it.
const FULL_ACCESS_WAIT: Duration = Duration::from_secs(3);

/// The full-access question (plugins.md §4.12): Lightair's own sheet rather than a system
/// prompt, so its Give full access button can wait a few seconds before it can be pressed.
pub(crate) struct FullAccessAsk {
    title: String,
    detail: String,
    opened: Instant,
    answer: Option<futures_channel::oneshot::Sender<bool>>,
}

impl StudioWindow {
    /// Shows running packages' requests for optional permissions as they come (one at a time).
    pub(crate) fn watch_permission_asks(cx: &mut Context<Self>) {
        let (wake, mut woken) = futures_channel::mpsc::unbounded::<()>();
        let wake = parking_lot::Mutex::new(wake);
        crate::permission_ask::set_waker(move || {
            let _ = wake.lock().unbounded_send(());
        });
        cx.spawn(async move |this, cx| {
            use futures_util::StreamExt;
            loop {
                let timer = cx.background_executor().timer(Duration::from_secs(1));
                let _ = futures_util::future::select(timer, woken.next()).await;
                let alive = this.update(cx, |this, cx| {
                    if this.packages.permission_ask.is_none()
                        && let Some(r) = crate::permission_ask::take()
                    {
                        let ticks = vec![true; r.permissions.len()];
                        this.packages.permission_ask = Some((r, ticks));
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn answer_permission_ask(&mut self, allow: bool, cx: &mut Context<Self>) {
        if let Some((r, ticks)) = self.packages.permission_ask.take() {
            let allowed: Vec<String> = if allow {
                r.permissions.iter().zip(&ticks).filter(|(_, t)| **t).map(|(p, _)| p.clone()).collect()
            } else {
                Vec::new()
            };
            r.answer(allowed);
        }
        cx.notify();
    }

    pub(crate) fn permission_ask_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (r, ticks) = self.packages.permission_ask.as_ref()?;
        let mut list = div().flex().flex_col().gap_1p5();
        for (i, (p, on)) in r.permissions.iter().zip(ticks).enumerate() {
            let words = Permission::parse(p).map_or_else(|_| p.clone(), |q| q.describe());
            let on = *on;
            list = list.child(
                div()
                    .id(("permission-ask", i))
                    .flex()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded(px(6.))
                    .bg(tok::bg_raised())
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some((_, ticks)) = this.packages.permission_ask.as_mut()
                            && let Some(t) = ticks.get_mut(i)
                        {
                            *t = !*t;
                        }
                        cx.notify();
                    }))
                    .child(
                        ui::icon(if on { "square-check" } else { "square" })
                            .flex_none()
                            .mt(px(1.))
                            .size(px(15.))
                            .text_color(if on { tok::interactive() } else { tok::text_tertiary() }),
                    )
                    .child(div().flex_1().min_w_0().text_size(px(12.5)).child(words)),
            );
        }
        let any = ticks.iter().any(|t| *t);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(tok::scrim())
                .occlude()
                .child(
                    div()
                        .id("permission-ask-sheet")
                        .flex()
                        .flex_col()
                        .gap_4()
                        .w(px(420.))
                        .p_5()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("“{}” asks for more", r.name)),
                        )
                        .children((!r.reason.trim().is_empty()).then(|| {
                            div()
                                .text_size(px(12.5))
                                .text_color(tok::text_secondary())
                                .child(format!("It says: “{}”", r.reason.trim()))
                        }))
                        .child(list)
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(tok::text_tertiary())
                                .child("You can take these back any time in the Packages panel."),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("permission-ask-no")
                                        .label("Don't allow")
                                        .small()
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_permission_ask(false, cx))),
                                )
                                .child(
                                    Button::new("permission-ask-yes")
                                        .label("Allow")
                                        .small()
                                        .primary()
                                        .disabled(!any)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_permission_ask(true, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Opens the full-access question; `answer` gets the choice (dropping it is a no).
    pub(crate) fn ask_full_access(
        &mut self,
        title: String,
        detail: String,
        answer: futures_channel::oneshot::Sender<bool>,
        cx: &mut Context<Self>,
    ) {
        let opened = Instant::now();
        self.packages.full_access = Some(FullAccessAsk { title, detail, opened, answer: Some(answer) });
        cx.notify();
        // redrawn as the count on the button changes (each second), so it becomes pressable on
        // its own
        cx.spawn(async move |this, cx| {
            loop {
                let elapsed = opened.elapsed();
                if elapsed >= FULL_ACCESS_WAIT {
                    break;
                }
                let next = Duration::from_secs(elapsed.as_secs() + 1);
                cx.background_executor().timer(next - elapsed + Duration::from_millis(5)).await;
                let open = this
                    .update(cx, |this, cx| {
                        let open = this.packages.full_access.as_ref().is_some_and(|a| a.opened == opened);
                        if open {
                            cx.notify();
                        }
                        open
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
        })
        .detach();
    }

    fn answer_full_access(&mut self, give: bool, cx: &mut Context<Self>) {
        if let Some(mut ask) = self.packages.full_access.take()
            && let Some(tx) = ask.answer.take()
        {
            let _ = tx.send(give);
        }
        cx.notify();
    }

    pub(crate) fn full_access_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.packages.full_access.as_ref()?;
        let left = FULL_ACCESS_WAIT.saturating_sub(ask.opened.elapsed());
        let ready = left.is_zero();
        let label =
            if ready { "Give full access".to_string() } else { format!("Give full access ({})", left.as_secs() + 1) };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(tok::scrim())
                .occlude()
                .child(
                    div()
                        .id("full-access-question")
                        .flex()
                        .flex_col()
                        .gap_4()
                        .w(px(420.))
                        .p_5()
                        .rounded(px(14.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(ui::icon("shield-alert").flex_none().size(px(18.)).text_color(tok::warn()))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(ask.title.clone()),
                                ),
                        )
                        .child(div().text_size(px(12.5)).text_color(tok::text_secondary()).child(ask.detail.clone()))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("full-access-cancel")
                                        .label("Cancel")
                                        .small()
                                        .primary()
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_full_access(false, cx))),
                                )
                                .child(
                                    Button::new("full-access-give")
                                        .label(label)
                                        .small()
                                        .ghost()
                                        .disabled(!ready)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_full_access(true, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Installs a prepared package after the install screen (and the full-access question when it
    /// asks for it). Shared by files, folders and catalogs.
    pub(crate) async fn confirm_and_install(
        this: &WeakEntity<StudioWindow>,
        cx: &mut AsyncWindowContext,
        prepared: Prepared,
    ) -> Option<lightair_packages::PackageId> {
        StudioWindow::install_prepared(this, cx, prepared, true).await
    }

    /// [`StudioWindow::confirm_and_install`], or without the install screen (`ask` false: a
    /// catalog package installed from its page, which shows what the screen would, and only
    /// when it asks for nothing; the full-access question is never skipped).
    pub(crate) async fn install_prepared(
        this: &WeakEntity<StudioWindow>,
        cx: &mut AsyncWindowContext,
        prepared: Prepared,
        ask: bool,
    ) -> Option<lightair_packages::PackageId> {
        let ask = ask
            || prepared.full_access
            || !prepared.permission_lines().is_empty()
            || !prepared.optional_lines().is_empty();
        if prepared.already {
            let note = format!("{} {} is already installed", prepared.name, prepared.version);
            let id = lightair_packages::PackageId::new(&prepared.id).ok();
            let _ = this.update(cx, |this, cx| this.package_note(note, cx));
            prepared.discard();
            return id;
        }
        let (title, detail) = install_screen(&prepared);
        // a check run (LIGHTAIR_OPEN, test copies only) has nobody to answer: the screen's text
        // goes to the log and it installs, so a script can check both
        let unattended = crate::secrets::open_hook().is_some();
        if !ask {
            tracing::info!(target: "packages", "installed from its page: {title}");
        } else if unattended {
            tracing::info!(target: "packages", "install screen: {title} {}", detail.replace('\n', " · "));
        } else {
            let answer = this
                .update_in(cx, |_, window, cx| {
                    window.prompt(PromptLevel::Info, &title, Some(&detail), &["Install", "Cancel"], cx)
                })
                .ok()?;
            if answer.await != Ok(0) {
                prepared.discard();
                return None;
            }
        }
        if prepared.full_access && unattended {
            tracing::info!(target: "packages", "full access asked: a check run doesn't give it");
            prepared.discard();
            return None;
        }
        if prepared.full_access {
            let (title, detail) = full_access_screen(&prepared);
            let (tx, rx) = futures_channel::oneshot::channel::<bool>();
            this.update(cx, |this, cx| this.ask_full_access(title, detail, tx, cx)).ok()?;
            if rx.await != Ok(true) {
                prepared.discard();
                return None;
            }
        }
        let name = prepared.name.clone();
        let result = cx.background_executor().spawn(async move { pk::install(prepared) }).await;
        let (note, id) = match &result {
            Ok(install) => {
                let m = &install.installed.manifest;
                let mut note = format!("Installed {} {}", m.name, m.version);
                if !install.missing_dependencies.is_empty() {
                    let needs: Vec<String> =
                        install.missing_dependencies.iter().map(|(id, r)| format!("{id} {r}")).collect();
                    note.push_str(&format!(". It also needs {}, not installed", needs.join(", ")));
                }
                (note, Some(install.installed.id().clone()))
            }
            Err(e) => (format!("Couldn't install {name}: {e}"), None),
        };
        let _ = this.update(cx, |this, cx| this.package_note(note, cx));
        id
    }

    /// Installs `id` (a version, or the newest) from a catalog: downloaded, checked against the
    /// catalog's attestation, then the install screen. `catalog`: `None` looks in every catalog,
    /// Lightair's first.
    pub(crate) fn install_from_catalog(
        &mut self,
        catalog: Option<String>,
        id: String,
        version: Option<String>,
        direct: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let catalog = catalog
            .map(|c| if c.ends_with('/') { c } else { format!("{c}/") })
            .or_else(|| catalogs::offers().into_iter().find(|o| o.id == id).map(|o| o.catalog_url));
        let Some(catalog) = catalog else {
            self.package_note(format!("{id} isn't in any catalog Lightair knows"), cx);
            self.done_installing(&id, cx);
            return;
        };
        self.package_note(format!("Downloading {}…", crate::packages::display_name(&id)), cx);
        cx.spawn_in(window, async move |this, cx| {
            let (c, i, v) = (catalog.clone(), id.clone(), version.clone());
            let read = cx.background_executor().spawn(async move { catalogs::prepare(&c, &i, v.as_deref()) }).await;
            let prepared = match read {
                Ok(p) => p,
                Err(e) => {
                    let title = format!("{} can't be installed", crate::packages::display_name(&id));
                    let detail = sentence(&e);
                    let _ = this.update(cx, |this, cx| this.done_installing(&id, cx));
                    if let Ok(answer) = this.update_in(cx, |_, window, cx| {
                        window.prompt(PromptLevel::Critical, &title, Some(&detail), &["OK"], cx)
                    }) {
                        let _ = answer.await;
                    }
                    return;
                }
            };
            let installed = StudioWindow::install_prepared(&this, cx, prepared, !direct).await;
            let _ = this.update(cx, |this, cx| this.done_installing(&id, cx));
            if let Some(installed) = installed {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.show_packages_panel(window, cx);
                    if let Some(panel) = this.packages_panel() {
                        panel.update(cx, |p, cx| p.reveal(installed, cx));
                    }
                });
            }
        })
        .detach();
    }

    /// The panel stops showing `id` as installing.
    fn done_installing(&self, id: &str, cx: &mut Context<Self>) {
        if let Some(panel) = self.packages_panel() {
            panel.update(cx, |p, cx| p.installed_one(id, cx));
        }
    }

    /// Asks whether to add a community catalog (its name, address and key fingerprint, and that
    /// it isn't checked by Lightair), then adds it.
    pub(crate) fn add_catalog_from_url(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let u = url.clone();
            let read = cx.background_executor().spawn(async move { catalogs::read_new(&u) }).await;
            let state = match read {
                Ok(s) => s,
                Err(e) => {
                    let detail = sentence(&e);
                    if let Ok(answer) = this.update_in(cx, |_, window, cx| window.prompt(PromptLevel::Warning, "That catalog can't be added", Some(&detail), &["OK"], cx)) {
                        let _ = answer.await;
                    }
                    return;
                }
            };
            let title = format!("Add the catalog “{}”?", state.name());
            let detail = format!(
                "Packages from this catalog aren't checked by Lightair.\n\n{}\nKey: {}\n\nIf the catalog's own page shows a different key, don't add it.",
                state.base_url,
                state.fingerprint()
            );
            let Ok(answer) = this.update_in(cx, |_, window, cx| window.prompt(PromptLevel::Info, &title, Some(&detail), &["Add", "Cancel"], cx)) else { return };
            if answer.await == Ok(0) {
                let name = state.name().to_string();
                catalogs::add(state);
                let _ = this.update_in(cx, |this, window, cx| {
                    this.package_note(format!("Added the catalog {name}"), cx);
                    this.show_packages_panel(window, cx);
                    if let Some(panel) = this.packages_panel() {
                        panel.update(cx, |p, cx| {
                            p.tab = Tab::Catalog;
                            cx.notify();
                        });
                    }
                });
            }
        })
        .detach();
    }

    /// Handles queued `lightair://` links: never installs without the install screen.
    pub(crate) fn handle_links(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for link in crate::links::take() {
            match link {
                Link::Install { id, version, catalog } => {
                    if let Some(c) = &catalog {
                        let known =
                            catalogs::catalogs().iter().any(|k| k.url.trim_end_matches('/') == c.trim_end_matches('/'));
                        if !known {
                            // a community catalog the user hasn't added: add it first
                            self.add_catalog_from_url(c.clone(), window, cx);
                            continue;
                        }
                    }
                    self.show_packages_panel(window, cx);
                    self.install_from_catalog(catalog, id, version, false, window, cx);
                }
                Link::Catalog { url } => self.add_catalog_from_url(url, window, cx),
                Link::Git { url, rev } => self.install_from_git(url, rev, window, cx),
            }
        }
    }

    /// Installs a package from a git repository: cloned off the UI thread, then the install screen.
    pub(crate) fn install_from_git(&mut self, url: String, rev: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_packages_panel(window, cx);
        self.package_note(format!("Getting {url} at {rev}…"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let read = cx.background_executor().spawn(async move { pk::prepare_git(&url, &rev) }).await;
            match read {
                Ok(prepared) => {
                    let _ = StudioWindow::confirm_and_install(&this, cx, prepared).await;
                }
                Err(e) => {
                    let _ =
                        this.update(cx, |this, cx| this.package_note(format!("Couldn't install from git: {e}"), cx));
                }
            }
        })
        .detach();
    }

    /// Updates every package with a newer version: one question for those asking for nothing
    /// new, and each one's own install screen when it asks for more.
    pub(super) fn update_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all = catalogs::updates();
        if all.is_empty() {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let plain: Vec<_> = all.iter().filter(|u| u.added_permissions.is_empty()).cloned().collect();
            let mut go_plain = plain.is_empty();
            if !plain.is_empty() {
                let names: Vec<String> = plain.iter().map(|u| format!("{} {}", u.name, u.newer)).collect();
                let title =
                    format!("Update {} {}?", plain.len(), if plain.len() == 1 { "package" } else { "packages" });
                let detail = format!(
                    "{}\n\nShows keep the versions they were saved with until you update them.",
                    names.join("\n")
                );
                if let Ok(answer) = this.update_in(cx, |_, window, cx| {
                    window.prompt(PromptLevel::Info, &title, Some(&detail), &["Update", "Cancel"], cx)
                }) {
                    go_plain = answer.await == Ok(0);
                }
            }
            for u in all {
                let asks = !u.added_permissions.is_empty();
                if !asks && !go_plain {
                    continue;
                }
                let (c, i, v) = (u.catalog_url.clone(), u.id.clone(), u.newer.clone());
                let read = cx.background_executor().spawn(async move { catalogs::prepare(&c, &i, Some(&v)) }).await;
                match read {
                    Ok(prepared) if asks => {
                        StudioWindow::confirm_and_install(&this, cx, prepared).await;
                    }
                    Ok(prepared) => {
                        let name = prepared.name.clone();
                        let result = cx.background_executor().spawn(async move { pk::install(prepared) }).await;
                        let note = match result {
                            Ok(i) => format!("Updated {} to {}", name, i.installed.manifest.version),
                            Err(e) => format!("Couldn't update {name}: {e}"),
                        };
                        let _ = this.update(cx, |this, cx| this.package_note(note, cx));
                    }
                    Err(e) => {
                        let note = format!("Couldn't update {}: {e}", u.name);
                        let _ = this.update(cx, |this, cx| this.package_note(note, cx));
                    }
                }
            }
        })
        .detach();
    }
}

impl StudioWindow {
    /// Development only (the check driver): the catalog paths without the native prompts, which a
    /// script can't answer. `pkg-catalog-add <url>`, `pkg-install <id> [version]` (logs the install
    /// screen's text, then installs), `pkg-install-file <path>` (a package file or folder, past its
    /// screen), `pkg-widget <id>`, `pkg-revoke <id> <permission>`,
    /// `pkg-grant <id> <permission>`, `pkg-refresh`, `pkg-panel installed|catalog|updates`,
    /// `pkg-request <id>` (`catalogs::request_install`), `pkg-link <url>` (parsed and logged), `pkg-log`.
    pub(crate) fn package_check(&mut self, cmd: &str, rest: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut args = rest.split_whitespace();
        match cmd {
            "pkg-catalog-add" => match catalogs::read_new(rest.trim()) {
                Ok(state) => {
                    tracing::info!(name = state.name(), key = %state.fingerprint(), "CHECK catalog read");
                    catalogs::add(state);
                }
                Err(e) => tracing::warn!("CHECK catalog can't be added: {e}"),
            },
            "pkg-install" => {
                let id = args.next().unwrap_or_default().to_string();
                let version = args.next().map(str::to_string);
                let Some(offer) = catalogs::offers().into_iter().find(|o| o.id == id) else {
                    tracing::warn!(id, "CHECK not in any catalog");
                    return;
                };
                match catalogs::prepare(&offer.catalog_url, &id, version.as_deref()) {
                    Ok(p) => {
                        let (title, detail) = install_screen(&p);
                        tracing::info!("CHECK install screen: {title} / {}", detail.replace('\n', " | "));
                        match pk::install(p) {
                            Ok(i) => {
                                tracing::info!(source = %pk::source_label(&i.installed.record.source), "CHECK installed {}", i.installed.id())
                            }
                            Err(e) => tracing::warn!("CHECK install failed: {e}"),
                        }
                    }
                    Err(e) => tracing::warn!("CHECK prepare failed: {e}"),
                }
            }
            // a package file or folder installed as Install from a file… does, past its screen
            "pkg-install-file" => match pk::prepare(std::path::Path::new(rest.trim())).and_then(pk::install) {
                Ok(i) => tracing::info!("CHECK installed {} {}", i.installed.id(), i.installed.version()),
                Err(e) => tracing::warn!("CHECK install failed: {e}"),
            },
            "pkg-widget" => {
                let id = rest.trim();
                match pk::widgets().iter().position(|w| w.id.as_str() == id) {
                    Some(i) => self.add_package_widget(i, window, cx),
                    None => tracing::warn!(id, "CHECK no widget from that package"),
                }
            }
            // every widget of an installed package, in its group (as Add all does)
            "pkg-add-all" => match lightair_packages::PackageId::new(rest.trim()) {
                Ok(id) => self.add_package_widgets(&id, None, window, cx),
                Err(e) => tracing::warn!("CHECK {e}"),
            },
            // install from a catalog as the listing's page does (one click when it asks for nothing)
            "pkg-get" => {
                let id = rest.trim().to_string();
                match catalogs::offers().into_iter().find(|o| o.id == id) {
                    Some(o) => self.install_from_catalog(Some(o.catalog_url), id, None, true, window, cx),
                    None => tracing::warn!(id, "CHECK not in any catalog"),
                }
            }
            "pkg-revoke" | "pkg-grant" => {
                let (id, perm) = (args.next().unwrap_or_default(), args.next().unwrap_or_default());
                if cmd == "pkg-revoke" {
                    crate::grants::revoke(id, perm);
                } else {
                    crate::grants::grant(id, perm);
                }
            }
            "pkg-refresh" => catalogs::refresh_now(),
            "pkg-panel" => {
                self.show_packages_panel(window, cx);
                // `installed`, `catalog`, `package <id>` (its page), `offer <id>` (its catalog
                // page), `tick <n…>` (widgets ticked on the open page), `catalogs` (the sheet), `scroll <px>`
                let mut words = rest.split_whitespace();
                let what = words.next().unwrap_or("installed").to_string();
                let arg: Vec<String> = words.map(str::to_string).collect();
                tracing::info!(panel = self.packages_panel().is_some(), what, "CHECK packages panel");
                if let Some(panel) = self.packages_panel() {
                    panel.update(cx, |p, cx| {
                        match what.as_str() {
                            "catalog" => {
                                p.tab = Tab::Catalog;
                                p.back(cx);
                            }
                            "package" => {
                                if let Some(id) = arg.first().and_then(|a| lightair_packages::PackageId::new(a).ok()) {
                                    p.tab = Tab::Installed;
                                    p.open_package(id, cx);
                                }
                            }
                            "offer" => {
                                if let Some(o) =
                                    arg.first().and_then(|a| catalogs::offers().into_iter().find(|o| &o.id == a))
                                {
                                    p.tab = Tab::Catalog;
                                    p.open_offer(o.catalog_url, o.id, cx);
                                }
                            }
                            "tick" => p.ticked = arg.iter().filter_map(|a| a.parse().ok()).collect(),
                            "catalogs" => p.catalogs_open = !p.catalogs_open,
                            "scroll" => {
                                let y = arg.first().and_then(|a| a.parse::<f32>().ok()).unwrap_or(0.);
                                p.scroll.set_offset(point(px(0.), px(-y)));
                            }
                            _ => {
                                p.tab = Tab::Installed;
                                p.back(cx);
                            }
                        }
                        cx.notify();
                    });
                }
            }
            // as the co-host's Install button does: queued, then the window's install flow
            "pkg-request" => catalogs::request_install(rest.trim(), None, None),
            "pkg-link" => {
                tracing::info!(link = ?crate::links::parse(rest.trim()), "CHECK link");
            }
            "pkg-log" => {
                for c in catalogs::catalogs() {
                    tracing::info!(name = c.name, url = c.url, error = ?c.error, packages = c.packages, current = c.current, "CHECK catalog");
                }
                for p in pk::installed().iter() {
                    tracing::info!(
                        id = %p.id(), version = %p.version(), source = %pk::source_label(&p.record.source),
                        withdrawn = ?catalogs::revoked_reason(p.id().as_str(), p.version()),
                        taken_back = ?crate::grants::revoked(p.id().as_str()),
                        granted = ?pk::granted_permissions(p),
                        hosts = ?pk::hosts_of(p.id(), p.version()),
                        "CHECK installed"
                    );
                }
                for u in catalogs::updates() {
                    tracing::info!(id = u.id, newer = u.newer, added = ?u.added_permissions, "CHECK update");
                }
                for (plugin, kinds) in crate::plugin_activity::tallies() {
                    for (k, t) in kinds {
                        tracing::info!(
                            plugin,
                            kind = k.label(),
                            count = t.count,
                            refused = t.refused,
                            "CHECK activity"
                        );
                    }
                }
                for n in crate::plugin_activity::notices() {
                    tracing::info!(text = n.text, refused = n.refused, "CHECK notice");
                }
            }
            // helpers (crate::helpers_host)
            "pkg-helpers" => {
                for p in pk::installed().iter() {
                    let id = p.id().as_str();
                    if let Some(st) = crate::helpers_host::status(id) {
                        tracing::info!(id, running = st.running, ready = st.ready, full_access = st.full_access, error = ?st.error, enabled = crate::helpers_host::enabled(id), declared = ?crate::helpers_host::declared(id), settings = ?crate::helpers_host::setting_values(id), "CHECK helper");
                    } else if p.manifest.contents.iter().any(|c| c.kind == lightair_packages::Kind::Helper) {
                        tracing::info!(id, enabled = crate::helpers_host::enabled(id), "CHECK helper not running");
                    }
                }
                for (package, name, c) in crate::helpers_host::commands() {
                    tracing::info!(package, name, command = c.id, title = c.title, "CHECK palette command");
                }
                for (package, name, st) in crate::helpers_host::steps() {
                    tracing::info!(package, name, step = st.id, title = st.title, "CHECK automation step");
                }
            }
            "pkg-command" => {
                let (id, command) =
                    (args.next().unwrap_or_default().to_string(), args.next().unwrap_or_default().to_string());
                std::thread::spawn(
                    move || tracing::info!(result = ?crate::helpers_host::run_command(&id, &command), "CHECK command"),
                );
            }
            "pkg-step" => {
                let (id, step) =
                    (args.next().unwrap_or_default().to_string(), args.next().unwrap_or_default().to_string());
                let params: serde_json::Value =
                    serde_json::from_str(&args.collect::<Vec<_>>().join(" ")).unwrap_or_else(|_| serde_json::json!({}));
                std::thread::spawn(move || {
                    let mut call = params.clone();
                    call["package"] = serde_json::json!(id);
                    call["step"] = serde_json::json!(step);
                    tracing::info!(result = ?crate::helpers_host::api("plugins.step", &call), "CHECK step");
                });
            }
            "pkg-export" => {
                let Some(dir) = self.studio.read(cx).workspace_dir() else { return };
                let workspace = self.studio.read(cx).workspace().clone();
                pk::record_show(&dir, &workspace);
                tracing::info!(result = ?pk::export_show(&dir, std::path::Path::new(rest.trim())), "CHECK export");
            }
            "pkg-bundled" => {
                let show = std::path::PathBuf::from(rest.trim());
                let missing: Vec<(lightair_packages::PackageId, Option<semver::Version>)> = pk::check_show(&show)
                    .map(|(_, res)| {
                        res.missing
                            .iter()
                            .map(|m| (m.id.clone(), m.locked.as_ref().map(|l| l.version.clone())))
                            .collect()
                    })
                    .unwrap_or_default();
                let found = pk::bundled_for(&show, &missing);
                tracing::info!(missing = ?missing, bundled = ?found, "CHECK bundled");
                for path in found {
                    match pk::prepare(&path) {
                        Ok(p) => {
                            let (title, detail) = install_screen(&p);
                            tracing::info!("CHECK install screen: {title} / {}", detail.replace('\n', " | "));
                            tracing::info!(result = ?pk::install(p).map(|i| i.installed.id().to_string()), "CHECK installed from the show");
                        }
                        Err(e) => tracing::warn!("CHECK prepare failed: {e}"),
                    }
                }
            }
            "pkg-remove" => {
                tracing::info!(result = ?lightair_packages::PackageId::new(rest.trim()).map_err(|e| e.to_string()).and_then(|id| pk::remove(&id, None)), "CHECK removed")
            }
            "pkg-git" => {
                let (url, rev) =
                    (args.next().unwrap_or_default().to_string(), args.next().unwrap_or("main").to_string());
                std::thread::spawn(move || match pk::prepare_git(&url, &rev) {
                    Ok(p) => {
                        let (title, detail) = install_screen(&p);
                        tracing::info!("CHECK install screen: {title} / {}", detail.replace('\n', " | "));
                        tracing::info!(result = ?pk::install(p).map(|i| format!("{} from {}", i.installed.id(), pk::source_label(&i.installed.record.source))), "CHECK installed from git");
                    }
                    Err(e) => tracing::warn!("CHECK git failed: {e}"),
                });
            }
            "pkg-helper-on" | "pkg-helper-off" => crate::helpers_host::set_enabled(rest.trim(), cmd == "pkg-helper-on"),
            "pkg-setting" => {
                let (id, key) =
                    (args.next().unwrap_or_default().to_string(), args.next().unwrap_or_default().to_string());
                let v: serde_json::Value =
                    serde_json::from_str(&args.collect::<Vec<_>>().join(" ")).unwrap_or(serde_json::Value::Null);
                crate::helpers_host::set_setting(&id, &key, v);
            }
            _ => tracing::warn!(cmd, "CHECK unknown command"),
        }
    }
}

/// "just now", "2 min ago", "3 h ago" from seconds since 1970.
fn ago(at: u64) -> String {
    let s = lightair_packages::catalog::now_unix().saturating_sub(at);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86400),
    }
}

/// The listing's newest version that isn't withdrawn or gone.
fn newest_of(o: &Offer) -> Option<String> {
    // asked for every card as it draws: kept until a catalog changes
    type Known = Option<(u64, std::collections::HashMap<(String, String), Option<String>>)>;
    static KNOWN: std::sync::Mutex<Known> = std::sync::Mutex::new(None);
    let now = catalogs::generation();
    let key = (o.catalog_url.clone(), o.id.clone());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if known.as_ref().is_none_or(|(g, _)| *g != now) {
        *known = Some((now, std::collections::HashMap::new()));
    }
    let map = &mut known.as_mut().expect("set above").1;
    map.entry(key).or_insert_with(|| read_newest(o)).clone()
}

fn read_newest(o: &Offer) -> Option<String> {
    o.listing
        .versions
        .iter()
        .filter(|(_, v)| !v.yanked && !v.gone)
        .map(|(k, _)| k.clone())
        .max_by(|a, b| semver::Version::parse(a).ok().cmp(&semver::Version::parse(b).ok()))
}

/// Where an offer stands here: what can be done with it.
#[derive(Clone, PartialEq)]
enum Standing {
    Install(String),
    Update(String),
    Installed,
    Installing,
    Withdrawn,
}

impl PackagesPanel {
    fn standing(&self, o: &Offer, have: Option<&Installed>) -> Standing {
        if self.installing.contains(&o.id) {
            return Standing::Installing;
        }
        match (have, newest_of(o)) {
            (_, None) => Standing::Withdrawn,
            (Some(h), Some(n)) if semver::Version::parse(&n).ok().as_ref().is_some_and(|v| v <= h.version()) => {
                Standing::Installed
            }
            (Some(_), Some(n)) => Standing::Update(n),
            (None, Some(n)) => Standing::Install(n),
        }
    }

    fn start_install(&mut self, o: &Offer, version: String, window: &mut Window, cx: &mut Context<Self>) {
        self.installing.insert(o.id.clone());
        let (catalog, id) = (o.catalog_url.clone(), o.id.clone());
        self.with_shell(cx, |w, cx| w.install_from_catalog(Some(catalog), id, Some(version), true, window, cx));
        cx.notify();
    }

    pub(super) fn catalog_tab(&mut self, cx: &mut Context<Self>) -> (Option<Div>, AnyElement) {
        let query = self.search_catalog.read(cx).value().trim().to_lowercase();
        let all = catalogs::offers_shared();
        let present: std::collections::BTreeSet<super::Shelf> = all
            .iter()
            .flat_map(|o| o.listing.kinds.iter().filter_map(|k| super::Shelf::of(&lightair_packages::Kind::parse(k))))
            .collect();
        let shelf = self.shelf[Tab::Catalog as usize].filter(|s| present.contains(s));
        let offers: Vec<&Offer> = all
            .iter()
            .filter(|o| {
                shelf.is_none_or(|s| {
                    o.listing.kinds.iter().any(|k| super::Shelf::of(&lightair_packages::Kind::parse(k)) == Some(s))
                })
            })
            .filter(|o| {
                query.is_empty()
                    || [
                        &o.listing.name,
                        &o.listing.summary,
                        &o.listing.publisher,
                        &o.listing.description,
                        &o.catalog_name,
                    ]
                    .iter()
                    .any(|t| t.to_lowercase().contains(&query))
            })
            .collect();
        let installed = pk::groups();
        let list = div()
            .id("pkg-catalog")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .scroll_y_with("pkg-catalog", &self.scroll)
            .when(!self.wide(), |d| d.children(self.filters(&present, false, cx)));
        let inline = if self.wide() { self.filters(&present, true, cx) } else { None };
        if offers.is_empty() {
            let (title, about) = if !catalogs::has_lightair() && catalogs::catalogs().is_empty() {
                ("No catalogs in this build", "Add one from + › Catalogs…")
            } else if catalogs::catalogs().is_empty() {
                ("No catalogs yet", "Add one from + › Catalogs…")
            } else if !query.is_empty() || shelf.is_some() {
                ("Nothing matches", "")
            } else if catalogs::fetching() {
                ("Checking the catalogs…", "")
            } else {
                ("Nothing listed yet", "The catalogs list nothing, or haven't been reached")
            };
            return (
                inline,
                list.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1p5()
                        .p_6()
                        .child(
                            div()
                                .max_w_full()
                                .text_center()
                                .text_size(px(13.))
                                .text_color(tok::text_secondary())
                                .child(title),
                        )
                        .when(!about.is_empty(), |d| {
                            d.child(
                                div()
                                    .max_w_full()
                                    .text_center()
                                    .text_size(px(12.))
                                    .text_color(tok::text_tertiary())
                                    .child(about),
                            )
                        }),
                )
                .into_any_element(),
            );
        }
        let mut grid = div().grid().grid_cols(self.columns(190.)).gap_x_3().gap_y(px(14.)).px_3().pt_1().pb_3();
        for (i, o) in offers.iter().enumerate() {
            let have = installed.iter().find(|v| v[0].id().as_str() == o.id).map(|v| v[0].clone());
            grid = grid.child(self.offer_card(i, o, have.as_ref(), cx));
        }
        (inline, list.child(grid).into_any_element())
    }

    fn offer_card(&self, i: usize, o: &Offer, have: Option<&Installed>, cx: &mut Context<Self>) -> Stateful<Div> {
        let l = &o.listing;
        let picture = l.previews.first().and_then(|u| crate::package_pictures::catalog_picture(u));
        let standing = self.standing(o, have);
        let installing = standing == Standing::Installing;
        let action: AnyElement = match standing.clone() {
            Standing::Install(v) | Standing::Update(v) => {
                let label = if matches!(standing, Standing::Update(_)) { "Update" } else { "Install" };
                let offer = o.clone();
                div()
                    .id(("pkg-offer-get", i))
                    .flex_none()
                    .h(px(22.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(tok::bg_selected())
                    .hover(|d| d.bg(tok::border_strong()))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.start_install(&offer, v.clone(), window, cx);
                    }))
                    .child(label)
                    .into_any_element()
            }
            Standing::Installed => div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .text_size(px(11.))
                .text_color(tok::text_tertiary())
                .child(ui::icon("check").size(px(12.)).text_color(tok::ok()))
                .child("Installed")
                .into_any_element(),
            Standing::Installing | Standing::Withdrawn => div().into_any_element(),
        };
        let line = match standing {
            Standing::Installing => "Installing…".to_string(),
            Standing::Withdrawn => "Withdrawn".to_string(),
            _ if !l.summary.is_empty() => l.summary.clone(),
            _ => o.catalog_name.clone(),
        };
        let (catalog, id) = (o.catalog_url.clone(), o.id.clone());
        div()
            .id(("pkg-offer", i))
            .group("pkg-offer")
            .flex()
            .flex_col()
            .gap(px(7.))
            .min_w_0()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.open_offer(catalog.clone(), id.clone(), cx)))
            .child(
                super::cover_frame(picture, if l.tier >= 3 { "puzzle" } else { "package" }, installing)
                    .group_hover("pkg-offer", |s| s.border_color(tok::text()))
                    .when(installing, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(3.))
                                .bg(tok::wash_strong())
                                .child(div().h_full().w(relative(0.5)).bg(tok::text())),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l.name.clone()),
                            )
                            .child(div().truncate().text_size(px(11.)).text_color(tok::text_secondary()).child(line)),
                    )
                    .child(action),
            )
    }

    /// A catalog listing's page: its pictures, what it is and asks for, and Install.
    pub(super) fn offer_page(&mut self, catalog: &str, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(o) = catalogs::offers_shared().iter().find(|o| o.catalog_url == catalog && o.id == id).cloned() else {
            self.view = View::List;
            return div().into_any_element();
        };
        let l = o.listing.clone();
        let have = pk::groups().iter().find(|v| v[0].id().as_str() == id).map(|v| v[0].clone());
        let standing = self.standing(&o, have.as_ref());
        // what its newest version asks for, read once from its attestation
        let key = (catalog.to_string(), id.to_string());
        if self.asked.as_ref().is_none_or(|(k, _)| *k != key) {
            self.asked = Some((key, catalogs::asked(catalog, id, None)));
        }
        let asked = self.asked.as_ref().map(|(_, a)| a.clone());
        let previews: Vec<String> = l.previews.clone();
        let shown = self.picture.min(previews.len().saturating_sub(1));
        let hero = previews.get(shown).and_then(|u| crate::package_pictures::catalog_picture(u));

        let mut page = div()
            .id("pkg-offer-page")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .scroll_y_with("pkg-offer-page", &self.scroll)
            .pb_4();
        page = page.child(self.back_row("Catalog", cx));
        let mut pictures = div().flex().flex_col().child(super::cover_frame(hero, "package", false).rounded(px(8.)));
        if previews.len() > 1 {
            let mut strip = div().grid().grid_cols(previews.len().min(6) as u16).gap_1p5().pt_2();
            for (k, url) in previews.iter().enumerate().take(6) {
                let thumb = crate::package_pictures::catalog_picture(url);
                strip = strip.child(
                    div()
                        .id(("pkg-offer-thumb", k))
                        .w_full()
                        .aspect_ratio(16. / 10.)
                        .rounded(px(4.))
                        .overflow_hidden()
                        .bg(tok::bg_canvas_well())
                        .border_1()
                        .cursor_pointer()
                        .when(k == shown, |d| d.border_color(tok::text()))
                        .when(k != shown, |d| d.border_color(tok::wash_faint()).opacity(0.65).hover(|d| d.opacity(1.)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.picture = k;
                            cx.notify();
                        }))
                        .children(thumb.map(|t| img(t).size_full().object_fit(ObjectFit::Cover))),
                );
            }
            pictures = pictures.child(strip);
        }
        // the name, who publishes it, what it holds
        let mut line = div().flex().items_center().gap_1().text_size(px(12.)).text_color(tok::text_secondary());
        if !l.publisher.is_empty() {
            line = line.child(div().flex_none().max_w(px(200.)).truncate().child(l.publisher.clone()));
            if o.lightair {
                line = line.child(
                    div()
                        .id("pkg-offer-tick")
                        .tooltip(ui::tip("From Lightair's catalog"))
                        .child(ui::icon("badge-check").size(px(13.)).text_color(tok::info())),
                );
            }
            line = line.child("·");
        }
        line = line.child(div().flex_1().min_w_0().child(if l.summary.is_empty() {
            o.catalog_name.clone()
        } else {
            l.summary.clone()
        }));
        let title = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .pt(px(14.))
            .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(l.name.clone()))
            .child(line);
        // its one action
        let offer = o.clone();
        let have_id = have.as_ref().map(|h| h.id().clone());
        let action: AnyElement = match standing {
            Standing::Install(v) | Standing::Update(v) => {
                let update = have.is_some();
                super::primary(
                    "pkg-offer-install",
                    if update { "refresh-cw" } else { "download" },
                    if update { "Update" } else { "Install" },
                )
                .on_click(cx.listener(move |this, _, window, cx| this.start_install(&offer, v.clone(), window, cx)))
                .into_any_element()
            }
            Standing::Installing => div()
                .flex_1()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(tok::bg_raised())
                .text_size(px(13.))
                .text_color(tok::text_secondary())
                .child("Installing…")
                .into_any_element(),
            Standing::Installed => Button::new("pkg-offer-open")
                .label("Open in Installed")
                .outline()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(id) = have_id.clone() {
                        this.tab = Tab::Installed;
                        this.open_package(id, cx);
                    }
                }))
                .into_any_element(),
            Standing::Withdrawn => div()
                .text_size(px(12.))
                .text_color(tok::warn())
                .child("Every version of it was withdrawn")
                .into_any_element(),
        };
        page = page.child(self.page_head(Some(pictures), title, div().flex().px_3().pt_3().child(action)));
        if !l.description.is_empty() {
            page = page.child(
                div()
                    .px_3()
                    .pt_3()
                    .max_w(px(680.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(tok::text_secondary())
                    .child(l.description.clone()),
            );
        }
        // what it asks for, in plain words
        page = page.child(super::section("PERMISSIONS", None));
        let asks: Vec<String> = match &asked {
            Some(Ok(a)) => {
                let mut v: Vec<String> = a
                    .permissions
                    .iter()
                    .map(|p| Permission::parse(p).map_or_else(|_| p.clone(), |q| sentence(&q.describe())))
                    .collect();
                if a.full_access {
                    v.insert(0, "Full access to this computer".into());
                }
                v
            }
            _ => Vec::new(),
        };
        let mut perms = div().flex().flex_col().gap_1p5().px_3().text_size(px(12.));
        if asks.is_empty() {
            perms = perms.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ui::icon("shield").size(px(14.)).text_color(tok::text_secondary()))
                    .child(if matches!(asked, Some(Ok(_))) { "Asks for none" } else { "Shown once it's installed" }),
            );
        }
        for a in asks {
            perms = perms.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(ui::icon("shield-alert").flex_none().mt(px(1.)).size(px(14.)).text_color(tok::warn()))
                    .child(div().flex_1().min_w_0().child(a)),
            );
        }
        if let Some(Ok(a)) = &asked
            && !a.optional_permissions.is_empty()
        {
            perms = perms.child(div().text_color(tok::text_tertiary()).child(format!(
                "May ask while it runs: {}",
                a.optional_permissions
                    .iter()
                    .map(|p| Permission::parse(p).map_or_else(|_| p.clone(), |q| q.describe()))
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        page = page.child(perms);
        // what it is
        let mut about = div().flex().flex_col().gap_1p5().px_3().max_w(px(680.));
        if let Some(v) = newest_of(&o) {
            about = about.child(super::fact("Version", v));
        }
        if !l.platforms.is_empty() {
            let names: Vec<&str> = l
                .platforms
                .iter()
                .map(|p| match p.as_str() {
                    "macos" => "Mac",
                    "windows" => "Windows",
                    "ios" => "iPhone and iPad",
                    "android" => "Android",
                    other => other,
                })
                .collect();
            about = about.child(super::fact("Works on", names.join(", ")));
        }
        about = about.child(super::fact(
            "From",
            if o.lightair { "Lightair's catalog".to_string() } else { o.catalog_name.clone() },
        ));
        if let Some(repo) = l.repository.clone() {
            let label = if repo.contains("github.com") { "GitHub" } else { "Open" };
            about = about.child(
                div()
                    .flex()
                    .gap_2()
                    .min_h(px(20.))
                    .text_size(px(12.))
                    .child(div().flex_none().w(px(84.)).text_color(tok::text_tertiary()).child("Source"))
                    .child(
                        div()
                            .id("pkg-offer-source")
                            .truncate()
                            .underline()
                            .cursor_pointer()
                            .text_color(tok::text())
                            .tooltip(ui::tip(repo.clone()))
                            .on_click({
                                let repo = repo.clone();
                                move |_, _, cx| cx.open_url(&repo)
                            })
                            .child(label),
                    ),
            );
        }
        page = page.child(super::section("ABOUT", None)).child(about);
        page.into_any_element()
    }

    /// The Catalogs sheet (+ › Catalogs…): the catalogs, how each is doing, removing one, and
    /// adding one by its address.
    pub(super) fn catalogs_sheet(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = div().flex().flex_col().gap_0p5();
        for (i, c) in catalogs::catalogs().into_iter().enumerate() {
            let status = match (&c.error, c.fetched) {
                (Some(e), _) => sentence(e),
                (None, Some(t)) if c.current => format!("{} packages · checked {}", c.packages, ago(t)),
                (None, Some(_)) => "Out of date: its list expired".into(),
                (None, None) => {
                    if catalogs::fetching() {
                        "Checking…".into()
                    } else {
                        "Not checked yet".into()
                    }
                }
            };
            let url = c.url.clone();
            rows = rows.child(
                div()
                    .id(("pkg-catalog-row", i))
                    .group("pkg-catalog-row")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .py_1()
                    .rounded(px(6.))
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(
                        ui::icon(if c.lightair { "badge-check" } else { "store" })
                            .size(px(14.))
                            .text_color(if c.lightair { tok::info() } else { tok::text_secondary() }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_size(px(12.5)).child(c.name.clone()))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if c.error.is_some() { tok::warn() } else { tok::text_tertiary() })
                                    .child(status),
                            ),
                    )
                    .child(ui::info(("pkg-catalog-about", i), format!("{}\nKey: {}", c.url, c.fingerprint)))
                    .when(!c.lightair, |d| {
                        d.child(
                            ui::icon_button(("pkg-catalog-remove", i), "trash", tok::text_secondary())
                                .tooltip(ui::tip("Remove (what you installed from it stays)"))
                                .on_click(move |_, _, _| catalogs::remove(&url)),
                        )
                    }),
            );
        }
        div()
            .id("pkg-catalogs-sheet")
            .absolute()
            .top(px(44.))
            .right(px(12.))
            .w(px(320.))
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border_strong())
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.catalogs_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_1()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tok::text_secondary())
                            .child("CATALOGS"),
                    )
                    .child(
                        Button::new("pkg-catalogs-refresh")
                            .icon(ui::icon("refresh-cw"))
                            .xsmall()
                            .ghost()
                            .tooltip("Check the catalogs now")
                            .on_click(|_, _, _| catalogs::refresh_now()),
                    )
                    .child(Button::new("pkg-catalogs-close").icon(ui::icon("x")).xsmall().ghost().on_click(
                        cx.listener(|this, _, _, cx| {
                            this.catalogs_open = false;
                            cx.notify();
                        }),
                    )),
            )
            .child(rows)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_1()
                    .pb_1()
                    .child(div().flex_1().child(TextInput::new(&self.catalog_url).small()))
                    .child(Button::new("pkg-catalog-add").label("Add").small().outline().on_click(cx.listener(
                        |this, _, window, cx| {
                            let url = this.catalog_url.read(cx).value().trim().to_string();
                            if url.is_empty() {
                                return;
                            }
                            this.catalog_url.update(cx, |s, cx| s.set_value("", window, cx));
                            this.with_shell(cx, |w, cx| w.add_catalog_from_url(url, window, cx));
                        },
                    ))),
            )
            .into_any_element()
    }

    /// The missing packages the show's lock says came from a catalog Lightair knows.
    pub(super) fn missing_from_catalogs(&self) -> Vec<(String, String, String)> {
        let known: Vec<String> = catalogs::catalogs().into_iter().map(|c| c.url).collect();
        self.show
            .missing
            .iter()
            .filter_map(|m| {
                let locked = m.locked.as_ref()?;
                match &locked.source {
                    lightair_packages::Source::Catalog { catalog, .. } if known.contains(catalog) => {
                        Some((catalog.clone(), m.id.to_string(), locked.version.to_string()))
                    }
                    _ => None,
                }
            })
            .collect()
    }
}
