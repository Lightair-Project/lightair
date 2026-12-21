//! The Media panel's list view, metadata and ratings (docs/plans/editor-media.md, E2-06): each
//! row shows the picture's size, true frame rate and codec, the start timecode, reel and length,
//! its stars and a Proxy chip. Ratings (1–5, 0 clears, X rejects) are kept in the project and act
//! on the clips picked in the panel. The facts are read from each file once, off the UI thread.

use std::collections::HashSet;

use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use lightair_render::media_facts::{Facts, PanelSort, PanelView};

use super::*;

/// What the panel keeps while it's open.
#[derive(Default)]
pub(super) struct MediaList {
    /// Media whose facts were asked for this session.
    pub(super) asked: HashSet<Id>,
    /// The clips picked in the panel (what the rating keys act on).
    pub picked: Vec<Id>,
}


/// A "Show on each clip" row: its label, its ⓘ, whether it's on, and the setting it turns.
type ShowRow = (&'static str, &'static str, bool, fn(&mut PanelView) -> &mut bool);
impl EditSession {
    pub(super) fn media_view(&self) -> PanelView {
        self.project.as_ref().map_or_else(PanelView::default, |p| p.panel_view())
    }

    /// A choice of the panel's, kept with the project (not an undo step).
    pub(super) fn set_media_view(&mut self, f: impl FnOnce(&mut PanelView), cx: &mut Context<Self>) {
        let Some(p) = self.project.as_mut() else { return };
        let mut v = p.panel_view();
        f(&mut v);
        p.set_panel_view(v);
        self.model.commit();
        cx.notify();
    }

    /// Reads the facts of media that have none, each file once, on a thread.
    pub(super) fn want_facts(&mut self) {
        let Some(p) = &self.project else { return };
        let wanted: Vec<(Id, PathBuf)> = p
            .media
            .iter()
            .filter(|m| matches!(m.kind, MediaKind::Video | MediaKind::Audio) && m.facts().is_none() && !self.media_list.asked.contains(&m.id) && m.path.is_file())
            .map(|m| (m.id, m.path.clone()))
            .collect();
        for (id, path) in wanted {
            self.media_list.asked.insert(id);
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Done::Facts(id, lightair_render::media_facts::read(&path)));
            });
        }
    }

    pub(super) fn take_facts(&mut self, id: Id, facts: Option<Facts>, cx: &mut Context<Self>) {
        let Some(facts) = facts else { return };
        if let Some(m) = self.project.as_mut().and_then(|p| p.media.iter_mut().find(|m| m.id == id)) {
            m.set_facts(&facts);
            // (saved with the project, not an edit: no undo step)
            self.model.commit();
            cx.notify();
        }
    }

    /// Stars for the clips: 0 clears (a rejected clip is taken back too).
    pub(super) fn rate_media(&mut self, ids: Vec<Id>, rating: u8, cx: &mut Context<Self>) {
        if ids.is_empty() {
            return;
        }
        self.change_project(
            |p| {
                for m in p.media.iter_mut().filter(|m| ids.contains(&m.id)) {
                    m.set_rating(Some(rating));
                    m.set_rejected(false);
                }
            },
            cx,
        );
    }

    /// X: rejects the clips (or takes the rejection back when they all are).
    pub(super) fn reject_media(&mut self, ids: Vec<Id>, cx: &mut Context<Self>) {
        let all = self.project.as_ref().is_some_and(|p| !ids.is_empty() && p.media.iter().filter(|m| ids.contains(&m.id)).all(|m| m.rejected()));
        self.change_project(
            |p| {
                for m in p.media.iter_mut().filter(|m| ids.contains(&m.id)) {
                    m.set_rejected(!all);
                }
            },
            cx,
        );
    }

    /// The rating keys (1–5, 0, X) on what's picked in the panel; whether they did something.
    pub(super) fn rate_keys(&mut self, rating: Option<u8>, cx: &mut Context<Self>) -> bool {
        let picked: Vec<Id> = self.media_list.picked.iter().copied().filter(|id| self.medium(*id).is_some()).collect();
        if picked.is_empty() {
            return false;
        }
        match rating {
            Some(r) => self.rate_media(picked, r, cx),
            None => self.reject_media(picked, cx),
        }
        true
    }

    /// Whether the panel's filters let `m` through.
    pub(super) fn media_visible(&self, m: &Media, v: &PanelView) -> bool {
        (!v.hide_rejected || !m.rejected()) && (v.min_rating == 0 || m.rating().unwrap_or(0) >= v.min_rating)
    }

    /// `media` in the panel's order.
    pub(super) fn media_sorted(&self, media: &mut [Media], v: &PanelView) {
        match v.sort {
            PanelSort::Added => {}
            PanelSort::Name => media.sort_by_key(|m| m.name.to_lowercase()),
            PanelSort::Rating => media.sort_by_key(|m| std::cmp::Reverse(m.rating().unwrap_or(0))),
            PanelSort::Duration => media.sort_by_key(|m| std::cmp::Reverse(m.duration_ms)),
        }
    }

    /// Under the search, one row: the kind (a menu: All, Takes, Video, Sound, Pictures), the grid
    /// or list, the rating filter and the "⋯" menu.
    pub(super) fn media_toolbar(&self, cx: &mut Context<Self>) -> Div {
        use super::MediaFilter;
        let v = self.media_view();
        let me = cx.entity().downgrade();
        const KINDS: [(&str, MediaFilter); 5] = [
            ("All", MediaFilter::All),
            ("Raw", MediaFilter::Takes),
            ("Video", MediaFilter::Video),
            ("Sound", MediaFilter::Sound),
            ("Pictures", MediaFilter::Pictures),
        ];
        let current = self.media_kind;
        let kind_name = KINDS.iter().find(|(_, k)| *k == current).map_or("All", |(n, _)| n);
        let kind = {
            let me = me.clone();
            Button::new("ed-media-kind")
                .label(kind_name)
                .xsmall()
                // filtered: it reads as the kind shown, on a raised chip, so the filter never hides
                .when(current == MediaFilter::All, |b| b.ghost())
                .when(current != MediaFilter::All, |b| b.outline())
                .dropdown_caret(true)
                .tooltip("Which media show")
                .dropdown_menu(move |mut menu, _, _| {
                    for (name, k) in KINDS {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(name).checked(k == current).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| {
                                    this.media_kind = k;
                                    cx.notify();
                                });
                            }
                        }));
                    }
                    menu
                })
        };
        let switch = |id: &'static str, icon: &'static str, on: bool, list: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_raised()).shadow_sm())
                .child(ui::icon(icon).size(px(13.)).text_color(if on { tok::text() } else { tok::text_tertiary() }))
                .on_click(cx.listener(move |this, _, _, cx| this.set_media_view(|v| v.list = list, cx)))
        };
        let filter_label = match v.min_rating {
            0 => "Rating".to_string(),
            5 => "5 stars".to_string(),
            n => format!("{n} and up"),
        };
        let filter = {
            let me = me.clone();
            Button::new("ed-media-filter")
                .icon(ui::icon("star"))
                .label(filter_label)
                .xsmall()
                .ghost()
                .dropdown_caret(true)
                .tooltip("Press 1–5 to rate the selected clip, 0 to clear, X to reject it.")
                .dropdown_menu(move |mut menu, _, _| {
                    for (label, n) in [("Any", 0u8), ("3 and up", 3), ("4 and up", 4), ("5 stars", 5)] {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(label).checked(n == v.min_rating).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| this.set_media_view(|v| v.min_rating = n, cx));
                            }
                        }));
                    }
                    let me2 = me.clone();
                    menu.separator().item(
                        PopupMenuItem::element(|_, _| {
                            div().flex().items_center().justify_between().gap_4().min_w(px(150.)).child("Hide rejected").child(ui::info("ed-hide-rej-info", "Rejected clips fade and stay out of the list. They stay in the project and on the timeline."))
                        })
                        .checked(v.hide_rejected)
                        .on_click(move |_, _, cx| {
                            if let Some(me) = me2.upgrade() {
                                me.update(cx, |this, cx| this.set_media_view(|v| v.hide_rejected = !v.hide_rejected, cx));
                            }
                        }),
                    )
                })
        };
        let more = {
            let me = me.clone();
            Button::new("ed-media-more").icon(ui::icon("ellipsis")).xsmall().ghost().tooltip("Sort and what shows on each clip").dropdown_menu(move |mut menu, _, _| {
                menu = menu.item(PopupMenuItem::label("Sort by"));
                for (label, s) in [("Date added", PanelSort::Added), ("Name", PanelSort::Name), ("Rating", PanelSort::Rating), ("Duration", PanelSort::Duration)] {
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(v.sort == s).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.set_media_view(|v| v.sort = s, cx));
                        }
                    }));
                }
                menu = menu.separator().item(PopupMenuItem::label("Show on each clip"));
                let rows: [ShowRow; 6] = [
                    ("Size and frame rate", "Frame rates are shown exactly: 23.976, not 24.", v.show_size_rate, |v| &mut v.show_size_rate),
                    ("Codec", "The video's codec, with its bit depth when that matters.", v.show_codec, |v| &mut v.show_codec),
                    ("Timecode and reel", "Where the clip starts on the camera's clock, and the card or reel it came from.", v.show_timecode, |v| &mut v.show_timecode),
                    ("Duration", "How long the clip is.", v.show_duration, |v| &mut v.show_duration),
                    ("Rating", "Stars are kept in the project, not in the file.", v.show_rating, |v| &mut v.show_rating),
                    ("Camera and date", "Reads the file's creation metadata.", v.show_camera, |v| &mut v.show_camera),
                ];
                for (label, hint, on, pick) in rows {
                    let me = me.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| div().flex().items_center().justify_between().gap_4().min_w(px(190.)).child(label).child(ui::info(SharedString::from(format!("ed-show-{label}")), hint)))
                            .checked(on)
                            .on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| this.set_media_view(|v| *pick(v) = !*pick(v), cx));
                                }
                            }),
                    );
                }
                menu
            })
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .pt_2()
            .child(kind)
            .child(div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_app()).border_1().border_color(tok::border()).child(switch("ed-media-grid", "layout-grid", !v.list, false, cx)).child(switch("ed-media-list", "list", v.list, true, cx)))
            .child(div().flex_1())
            .child(filter)
            .child(more)
    }

    /// The project's media as rows.
    pub(super) fn media_rows(&self, media: &[Media], cx: &mut Context<Self>) -> Div {
        let v = self.media_view();
        let hidden = self.drag_hidden.clone();
        let ed = cx.entity().downgrade();
        let mut list = div().flex().flex_col().gap_0p5();
        for (n, m) in media.iter().enumerate() {
            let id = m.id;
            let picked = self.media_list.picked.contains(&id);
            let facts = m.facts();
            let icon = match m.kind {
                MediaKind::Video => "film",
                MediaKind::Audio => "music",
                MediaKind::Image => "image",
                MediaKind::Composition => "film",
            };
            let thumb = (m.kind == MediaKind::Image).then(|| m.path.clone());
            // line 1: size · exact frame rate · codec
            let mut one: Vec<String> = Vec::new();
            if v.show_size_rate && m.kind != MediaKind::Audio {
                one.push(format!("{}×{}", m.width, m.height));
                if let Some(r) = facts.as_ref().and_then(|f| f.rate_label()) {
                    one.push(format!("{r} fps"));
                }
            }
            if v.show_codec && let Some(f) = &facts {
                one.push(f.codec.clone());
            }
            // line 2: start timecode · reel · length
            let mut two: Vec<String> = Vec::new();
            if v.show_timecode
                && m.kind != MediaKind::Image
                && let Some(f) = &facts
            {
                two.push(f.timecode_label().unwrap_or_else(|| "No timecode".into()));
                if let Some(r) = &f.reel {
                    two.push(format!("Reel {r}"));
                }
            }
            if v.show_duration && m.kind != MediaKind::Image {
                two.push(short(m.duration_ms));
            }
            let camera = v.show_camera.then(|| facts.as_ref().map(|f| [f.camera.clone(), f.created.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · "))).flatten().filter(|s| !s.is_empty());
            let rating = m.rating().unwrap_or(0);
            let rejected = m.rejected();
            let proxy = m.proxy().is_some();
            let source = MediaSource::Media(id);
            let drag = DraggedMedia::new(m.name.clone(), source.clone(), thumb.clone(), icon, &hidden);
            let (menu_ed, menu_source, open_source) = (ed.clone(), source.clone(), source.clone());
            let stars = div().flex_none().flex().items_center().children((1..=5u8).map(|s| {
                div()
                    .id(SharedString::from(format!("ed-star-{n}-{s}")))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .line_height(px(12.))
                    .text_color(if s <= rating { tok::warn() } else { tok::border_strong() })
                    .child("★")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        // the same star again clears
                        let now = this.medium(id).and_then(|m| m.rating()).unwrap_or(0);
                        this.rate_media(vec![id], if now == s { 0 } else { s }, cx);
                    }))
            }));
            list = list.child(
                div()
                    .id(SharedString::from(format!("ed-mrow-{n}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_1()
                    .rounded(px(6.))
                    .cursor_grab()
                    .when(picked, |d| d.bg(tok::bg_selected()))
                    .when(!picked, |d| d.hover(|d| d.bg(tok::bg_raised())))
                    .when(rejected, |d| d.opacity(0.45))
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        if ev.click_count() == 2 {
                            this.open_in_source(open_source.clone(), 0, cx);
                            return;
                        }
                        let m = ev.modifiers();
                        if m.shift || m.platform || m.control {
                            if let Some(i) = this.media_list.picked.iter().position(|p| *p == id) {
                                this.media_list.picked.remove(i);
                            } else {
                                this.media_list.picked.push(id);
                            }
                        } else {
                            this.media_list.picked = vec![id];
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(64.))
                            .h(px(38.))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .bg(tok::bg_canvas_well())
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|d| match thumb {
                                Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Cover)),
                                None => d.child(ui::icon(icon).size(px(16.)).text_color(tok::text_tertiary())),
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().text_size(px(12.5)).truncate().child(m.name.clone()))
                                    .children((v.show_rating && !rejected).then_some(stars))
                                    .children(rejected.then(|| div().flex_none().text_size(px(11.)).text_color(tok::error()).child("✕ Rejected"))),
                            )
                            .children((!one.is_empty()).then(|| div().text_size(px(11.)).font_family(ui::MONO).text_color(tok::text_tertiary()).truncate().child(one.join(" · "))))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().text_size(px(11.)).font_family(ui::MONO).text_color(tok::text_tertiary()).truncate().child(two.join(" · ")))
                                    .children(proxy.then(|| div().flex_none().h(px(16.)).px_1().flex().items_center().rounded(px(3.)).text_size(px(10.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::info()).bg(tok::info().opacity(0.14)).child("Proxy"))),
                            )
                            .children(camera.map(|c| div().text_size(px(11.)).text_color(tok::text_tertiary()).truncate().child(c))),
                    )
                    .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
                    .context_menu(move |menu, _, cx| menus::media_menu(menu, &menu_ed, menu_source.clone(), cx)),
            );
        }
        list
    }
}

impl EditSession {
    /// For the check driver: `list`, `grid`, `pick <n,n…>` (media by place), `rate <0-5>`,
    /// `reject`, `min <0-5>`, `hide-rejected`, `quality <auto|full|half|quarter>`, `drops <n>`
    /// (the chip as if frames dropped), `chip` (its popover), `play`, `stop`.
    pub fn check_media(&mut self, what: &str, cx: &mut Context<Self>) {
        use lightair_render::media_facts::PlaybackQuality as Q;
        // the sheets' own drivers: `proxies …`, `collect …`, `versions …`
        let (head, rest) = what.split_once(' ').unwrap_or((what, ""));
        match head {
            "proxies" => return self.check_proxies(rest, cx),
            "collect" => return self.check_collect(rest, cx),
            "versions" => return self.check_versions(rest, cx),
            _ => {}
        }
        let mut it = what.split_whitespace();
        let arg = it.next().unwrap_or("");
        match (arg, it.next()) {
            ("list", _) => self.set_media_view(|v| v.list = true, cx),
            ("grid", _) => self.set_media_view(|v| v.list = false, cx),
            ("pick", Some(n)) => {
                let ids: Vec<Id> = self.project.as_ref().map(|p| n.split(',').filter_map(|i| i.parse::<usize>().ok()).filter_map(|i| p.media.get(i).map(|m| m.id)).collect()).unwrap_or_default();
                self.media_list.picked = ids;
                cx.notify();
            }
            ("rate", Some(n)) => {
                self.rate_keys(n.parse().ok(), cx);
            }
            ("reject", _) => {
                self.rate_keys(None, cx);
            }
            ("min", Some(n)) => self.set_media_view(|v| v.min_rating = n.parse().unwrap_or(0), cx),
            ("hide-rejected", _) => self.set_media_view(|v| v.hide_rejected = !v.hide_rejected, cx),
            ("quality", Some(q)) => {
                let q = match q {
                    "auto" => Q::Auto,
                    "half" => Q::Half,
                    "quarter" => Q::Quarter,
                    _ => Q::Full,
                };
                self.set_quality(q, cx);
            }
            ("drops", Some(n)) => {
                for _ in 0..n.parse::<u32>().unwrap_or(1) {
                    self.playback.dropped_one(std::time::Instant::now());
                }
                cx.notify();
            }
            ("chip", _) => {
                self.playback.popover = Some(point(px(900.), px(560.)));
                cx.notify();
            }
            ("play", _) => self.play(cx),
            ("stop", _) => self.stop(cx),
            _ => {}
        }
    }
}
