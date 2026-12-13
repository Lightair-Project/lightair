//! The inspector's font picker (lightair-core's docs/fonts.md §7): a text clip's font, from the
//! fonts every Lightair app ships or the whole catalogue (downloaded the first time it's used,
//! checked against the catalogue, kept in the font cache), and its weight. Fonts a project uses
//! that aren't on this computer yet download when it opens (§6).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lightair_fonts::{Cache, Catalog, Category, FontFile, FontRef, Style, bundled, resolve};
use lightair_render::sequence::{Content, TextStyle};

use super::*;

/// The categories offered, in order.
const CATEGORIES: [(&str, Option<Category>); 6] = [
    ("All", None),
    ("Sans", Some(Category::Sans)),
    ("Serif", Some(Category::Serif)),
    ("Display", Some(Category::Display)),
    ("Handwriting", Some(Category::Handwriting)),
    ("Mono", Some(Category::Mono)),
];

/// The weights offered by name (a family shows those it has).
const WEIGHTS: [(u16, &str); 7] = [
    (300, "Light"),
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
    (800, "Heavy"),
    (900, "Black"),
];

/// A list row's height.
const ROW: f32 = 34.;

/// Where downloaded fonts are kept.
fn cache_root() -> PathBuf {
    lightair_platform::paths::data_dir().join("cache").join("fonts")
}

/// The catalogue shipped with the bundled fonts.
fn load_catalog() -> Option<Catalog> {
    let path = lightair_preview::bundled_fonts_folder()?.join("fonts-catalog.json");
    Catalog::from_json(&std::fs::read_to_string(path).ok()?).ok()
}

/// The file names the app ships (lower case), to tell which catalogue files are here already.
fn bundled_files() -> HashSet<String> {
    let Some(folder) = lightair_preview::bundled_fonts_folder() else { return HashSet::new() };
    let Ok(m) = bundled::Manifest::read(&folder) else { return HashSet::new() };
    m.families
        .iter()
        .flat_map(|f| f.files.iter())
        .filter_map(|p| Path::new(p).file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .collect()
}

/// Whether a catalogue file is on this computer (shipped, or downloaded).
fn is_here(file: &FontFile, shipped: &HashSet<String>, cache: Option<&Cache>) -> bool {
    let name = Path::new(&file.blob.path).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    shipped.contains(&name) || cache.is_some_and(|c| c.path(&file.blob).is_some())
}

/// Downloads a font's file into the cache (the desktop's HTTP client; each source in turn, the
/// bytes checked against the catalogue), then gives the renderer the fonts again.
fn download(catalog: &Catalog, want: &FontRef) -> Result<(), String> {
    let mut cache = Cache::open(cache_root()).map_err(|e| e.to_string())?;
    let agent = ureq::Agent::config_builder()
        .tls_config(lightair_live::net::tls_config())
        .timeout_global(Some(std::time::Duration::from_secs(60)))
        .build()
        .new_agent();
    let fetch = |url: &str| -> Result<Vec<u8>, String> {
        let mut res = agent.get(url).call().map_err(|e| e.to_string())?;
        res.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string())
    };
    lightair_fonts::fetch::ensure(catalog, want, &mut cache, &fetch).map_err(|e| e.to_string())?;
    lightair_preview::reload_fonts();
    Ok(())
}

/// The weights a family has, of those offered by name.
pub(super) fn weights_of(catalog: &Catalog, family: &str) -> Vec<u16> {
    let Some(f) = catalog.family(family) else { return Vec::new() };
    let mut have: Vec<u16> = WEIGHTS
        .iter()
        .map(|w| w.0)
        .filter(|w| {
            f.files.iter().filter(|x| x.style == Style::Normal).any(|x| {
                x.weight == *w || x.axes.iter().any(|a| a.tag == "wght" && a.min <= *w as f32 && *w as f32 <= a.max)
            })
        })
        .collect();
    // (five at most: the usual ones first)
    if have.len() > 5 {
        have.retain(|w| [300, 400, 500, 700, 900].contains(w));
    }
    have
}

fn weight_name(w: u16) -> &'static str {
    WEIGHTS.iter().min_by_key(|x| x.0.abs_diff(w)).map_or("Regular", |x| x.1)
}

/// A row of the picker's list.
#[derive(Clone)]
enum Row {
    Head(&'static str, Option<usize>),
    /// The renderer's own sans-serif (no font named).
    Default,
    Family {
        name: SharedString,
        here: bool,
    },
}

/// The picker's state.
pub(super) struct FontPicker {
    pub open: bool,
    pub search: Option<Entity<InputState>>,
    category: Option<Category>,
    pub catalog: Option<Arc<Catalog>>,
    loading: bool,
    shipped: Arc<HashSet<String>>,
    /// Families downloaded (some file of theirs), as the cache says when the catalogue loaded,
    /// and since.
    cached: HashSet<String>,
    pub downloading: HashSet<String>,
    /// Each family's name drawn in itself (made once, off the window's thread).
    previews: HashMap<String, PathBuf>,
    previews_asked: HashSet<String>,
    list: UniformListScrollHandle,
    /// The project whose missing fonts were asked for.
    fetched_for: Option<Id>,
}

impl FontPicker {
    pub fn new() -> FontPicker {
        FontPicker {
            open: false,
            search: None,
            category: None,
            catalog: None,
            loading: false,
            shipped: Arc::new(HashSet::new()),
            cached: HashSet::new(),
            downloading: HashSet::new(),
            previews: HashMap::new(),
            previews_asked: HashSet::new(),
            list: UniformListScrollHandle::new(),
            fetched_for: None,
        }
    }
}

/// What the picker's background work sends back.
pub(super) enum FontDone {
    Catalog(Arc<Catalog>, HashSet<String>, HashSet<String>),
    Previews(Vec<(String, Option<PathBuf>)>),
    /// A font downloaded (or not) for a clip (`None`: for the open project).
    Downloaded(FontRef, Option<Id>, Result<(), String>),
    /// The open project's missing fonts are here: its texts are drawn again.
    ProjectFonts(usize),
}

impl EditSession {
    /// The catalogue, read once (off the window's thread).
    fn want_catalog(&mut self) {
        if self.fonts.catalog.is_some() || self.fonts.loading {
            return;
        }
        self.fonts.loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let Some(catalog) = load_catalog() else {
                tracing::warn!("fonts: the catalogue isn't there (`cargo xtask fonts`)");
                return;
            };
            let cache = Cache::open(cache_root()).ok();
            let cached = cache.map(|c| c.entries().map(|(_, e)| e.family.clone()).collect()).unwrap_or_default();
            let _ = tx.send(Done::Fonts(FontDone::Catalog(Arc::new(catalog), bundled_files(), cached)));
        });
    }

    pub(super) fn take_fonts(&mut self, done: FontDone, cx: &mut Context<Self>) {
        match done {
            FontDone::Catalog(c, shipped, cached) => {
                self.fonts.catalog = Some(c);
                self.fonts.shipped = Arc::new(shipped);
                self.fonts.cached = cached;
                self.fonts.loading = false;
            }
            FontDone::Previews(made) => {
                for (family, path) in made {
                    if let Some(p) = path {
                        self.fonts.previews.insert(family, p);
                    }
                }
            }
            FontDone::Downloaded(font, clip, r) => {
                self.fonts.downloading.remove(&font.family);
                match r {
                    Ok(()) => {
                        self.fonts.cached.insert(font.family.clone());
                        // (drawn in itself now that it's here)
                        self.fonts.previews_asked.remove(&font.family);
                        if let Some(clip) = clip {
                            self.set_font(clip, Some(font), cx);
                        }
                    }
                    Err(e) => {
                        tracing::warn!(family = font.family, "font download: {e}");
                        self.note = Some(
                            format!("{} couldn't be downloaded. Check the connection and pick it again.", font.family)
                                .into(),
                        );
                    }
                }
            }
            FontDone::ProjectFonts(n) => {
                if n > 0 {
                    // made with a fallback before the fonts came: drawn again
                    self.restart_renderer(cx);
                }
            }
        }
        cx.notify();
    }

    /// The open project's fonts that aren't on this computer: downloaded, then its texts drawn
    /// again (once per project opened).
    pub(super) fn want_project_fonts(&mut self) {
        let Some(id) = self.project.as_ref().map(|p| p.id) else { return };
        if self.fonts.fetched_for == Some(id) {
            return;
        }
        self.fonts.fetched_for = Some(id);
        let Some(p) = self.project.as_ref() else { return };
        let mut wanted: Vec<FontRef> = Vec::new();
        for canvas in &p.canvases {
            for t in &canvas.sequence.tracks {
                for c in &t.clips {
                    if let Some(Content::Text(s)) = &c.content
                        && let Some(f) = &s.font
                        && !wanted.iter().any(|w| w.same_face(f))
                    {
                        wanted.push(f.clone());
                    }
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let Some(catalog) = load_catalog() else { return };
            let shipped = bundled_files();
            let cache = Cache::open(cache_root()).ok();
            let missing: Vec<FontRef> = wanted
                .into_iter()
                .filter(|w| {
                    resolve::in_catalog(&catalog, w).is_some_and(|(_, f)| !is_here(f, &shipped, cache.as_ref()))
                })
                .collect();
            drop(cache);
            tracing::info!(missing = missing.len(), "fonts the open project uses, not on this computer");
            let mut got = 0;
            for w in &missing {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| download(&catalog, w)))
                    .unwrap_or_else(|_| Err("the download stopped".into()))
                {
                    Ok(()) => got += 1,
                    Err(e) => tracing::warn!(family = w.family, "font the project uses: {e}"),
                }
            }
            let _ = tx.send(Done::Fonts(FontDone::ProjectFonts(got)));
        });
    }

    /// Each family's name drawn in its own font, for the families that are here and not drawn yet.
    fn want_previews(&mut self, families: Vec<String>) {
        let wanted: Vec<String> =
            families.into_iter().filter(|f| self.fonts.previews_asked.insert(f.clone())).collect();
        if wanted.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            lightair_preview::install_fonts();
            let dir = lightair_platform::paths::data_dir().join("cache").join("font-previews");
            let _ = std::fs::create_dir_all(&dir);
            let made = wanted
                .into_iter()
                .map(|family| {
                    let safe: String =
                        family.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
                    let path = dir.join(format!("{safe}.png"));
                    if path.is_file() {
                        return (family, Some(path));
                    }
                    let style = TextStyle {
                        font: Some(FontRef::new(family.clone(), 400)),
                        bold: false,
                        align: 0,
                        width: 4000.0,
                        size: 48.0,
                        ..TextStyle::title(&family)
                    };
                    let r = lightair_render::generate::text(&style);
                    let made = image::RgbaImage::from_raw(r.size.0, r.size.1, r.rgba).and_then(|img| {
                        // two lines' worth of points tall at most (Retina), at most the list's width
                        let k = (40.0 / img.height() as f32).min(540.0 / img.width() as f32).min(1.0);
                        let (w, h) =
                            (((img.width() as f32 * k) as u32).max(1), ((img.height() as f32 * k) as u32).max(1));
                        let mut small = image::imageops::resize(&img, w, h, image::imageops::FilterType::Lanczos3);
                        for p in small.pixels_mut() {
                            let a = p[3] as u32;
                            if a > 0 && a < 255 {
                                for c in 0..3 {
                                    p[c] = ((p[c] as u32 * 255 + a / 2) / a).min(255) as u8;
                                }
                            }
                        }
                        small.save(&path).ok().map(|_| path.clone())
                    });
                    (family, made)
                })
                .collect();
            let _ = tx.send(Done::Fonts(FontDone::Previews(made)));
        });
    }

    /// Before the inspector draws: the catalogue read, and the families on this computer drawn in
    /// themselves (the picked clip's font; with the picker open, every family that's here).
    pub(super) fn sync_fonts(&mut self) {
        let font = self.selected.and_then(|id| self.seq()?.clip(id)).and_then(|c| match &c.content {
            Some(Content::Text(t)) => Some(t.font.as_ref().map(|f| f.family.clone())),
            _ => None,
        });
        let Some(font) = font else {
            self.fonts.open = false;
            return;
        };
        self.want_catalog();
        let mut want: Vec<String> = font.into_iter().collect();
        if self.fonts.open && self.fonts.catalog.is_some() {
            want.extend(bundled::FAMILIES.iter().filter(|f| **f != bundled::EMOJI).map(|f| f.to_string()));
            want.extend(self.fonts.cached.iter().cloned());
            want.extend(self.project_families());
        }
        self.want_previews(want);
    }

    /// The families the open project's texts use, in the order they first appear.
    fn project_families(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(p) = &self.project {
            for canvas in &p.canvases {
                for t in &canvas.sequence.tracks {
                    for c in &t.clips {
                        if let Some(Content::Text(s)) = &c.content
                            && let Some(f) = &s.font
                            && !out.contains(&f.family)
                        {
                            out.push(f.family.clone());
                        }
                    }
                }
            }
        }
        out
    }

    /// Changes a text clip's look (every caption's, for a caption).
    pub(super) fn restyle_text(&mut self, clip: Id, f: impl Fn(&mut TextStyle), cx: &mut Context<Self>) {
        let on_captions = self
            .seq()
            .and_then(|s| s.find(clip))
            .is_some_and(|(t, _)| self.seq().is_some_and(|s| s.tracks[t].captions));
        if on_captions {
            self.restyle_captions(f, cx);
        } else {
            self.change(
                |s| {
                    if let Some(Content::Text(t)) = s.clip_mut(clip).and_then(|c| c.content.as_mut()) {
                        f(t);
                    }
                },
                cx,
            );
        }
    }

    /// Puts `font` on a text clip (`None`: the renderer's own sans-serif), downloading it first
    /// when its file isn't here.
    pub(super) fn set_font(&mut self, clip: Id, font: Option<FontRef>, cx: &mut Context<Self>) {
        // (read here if the picker hasn't yet: a font is never put on without its file)
        if font.is_some() && self.fonts.catalog.is_none() {
            self.fonts.catalog = load_catalog().map(Arc::new);
            self.fonts.shipped = Arc::new(bundled_files());
        }
        if let Some(f) = &font
            && let Some(catalog) = self.fonts.catalog.clone()
            && let Some((_, file)) = resolve::in_catalog(&catalog, f)
        {
            let cache = Cache::open(cache_root()).ok();
            if !is_here(file, &self.fonts.shipped, cache.as_ref()) {
                if self.fonts.downloading.insert(f.family.clone()) {
                    let (tx, f) = (self.tx.clone(), f.clone());
                    std::thread::spawn(move || {
                        // (whatever happens, the picker hears back, so it never stays "Downloading…")
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| download(&catalog, &f)))
                            .unwrap_or_else(|_| Err("the download stopped".into()));
                        let _ = tx.send(Done::Fonts(FontDone::Downloaded(f, Some(clip), r)));
                    });
                }
                cx.notify();
                return;
            }
        }
        self.restyle_text(
            clip,
            |t| {
                t.font = font.clone();
                // a font's weight says how bold it is
                if font.is_some() {
                    t.bold = false;
                }
            },
            cx,
        );
    }

    /// Picks a family for the selected text clip: at the weight it has nearest the one now.
    fn pick_family(&mut self, family: Option<String>, cx: &mut Context<Self>) {
        let Some(clip) = self.selected else { return };
        let Some(Content::Text(t)) = self.seq().and_then(|s| s.clip(clip)).and_then(|c| c.content.clone()) else {
            return;
        };
        let font = family.map(|name| {
            let now = t.font.as_ref().map_or(if t.bold { 700 } else { 400 }, |f| f.weight);
            let have = self.fonts.catalog.as_ref().map(|c| weights_of(c, &name)).unwrap_or_default();
            let weight = have.iter().copied().min_by_key(|w| w.abs_diff(now)).unwrap_or(400);
            FontRef::new(name, weight)
        });
        self.set_font(clip, font, cx);
    }

    /// For the check driver: the first text clip picked, then its picker opened (`open`) or a
    /// family put on it.
    pub fn check_font(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.seq().and_then(|s| {
            s.tracks.iter().flat_map(|t| &t.clips).find(|c| matches!(c.content, Some(Content::Text(_)))).map(|c| c.id)
        });
        let Some(id) = first else { return };
        self.pick_only(Some(id));
        self.tab = InspectorTab::Text;
        if what == "open" {
            self.open_font_picker(window, cx);
        } else {
            self.pick_family(Some(what.to_string()), cx);
        }
        cx.notify();
    }

    pub(super) fn open_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.want_catalog();
        if self.fonts.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search fonts"));
            let sub = cx.subscribe(&input, |this, _, _: &gpui_kit::component::input::InputEvent, cx| {
                this.fonts.list.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.fonts.search = Some(input);
        }
        self.fonts.open = true;
        if let Some(input) = &self.fonts.search {
            input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn close_font_picker(&mut self, cx: &mut Context<Self>) {
        if self.fonts.open {
            self.fonts.open = false;
            cx.notify();
        }
    }

    /// The Text tab's font: the family (drawn in itself) that opens the picker, and its weights.
    pub(super) fn font_section(&self, clip: Id, t: &TextStyle, mut body: Div, cx: &mut Context<Self>) -> Div {
        let family = t.font.as_ref().map(|f| f.family.clone());
        let downloading = family.as_ref().is_some_and(|f| self.fonts.downloading.contains(f));
        let preview = family.as_ref().and_then(|f| self.fonts.previews.get(f).cloned());
        let open = self.fonts.open;
        let face = match (&family, preview) {
            (Some(_), Some(p)) => div().h(px(20.)).child(img(p).h(px(20.)).object_fit(ObjectFit::Contain)),
            (Some(f), None) => div().text_size(px(13.)).child(f.clone()),
            (None, _) => div().text_size(px(13.)).text_color(tok::text_secondary()).child("Default"),
        };
        let tile = div()
            .id("ed-font")
            .h(px(40.))
            .px_2p5()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(6.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(if open { tok::text() } else { tok::border() })
            .hover(|d| d.border_color(tok::border_strong()))
            .cursor_pointer()
            .child(div().flex_1().min_w_0().overflow_hidden().child(face))
            .when(downloading, |d| {
                d.child(div().text_size(px(11.)).text_color(tok::text_secondary()).child("Downloading…"))
            })
            .child(ui::icon("chevron-down").size(px(14.)).text_color(tok::text_secondary()))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.fonts.open {
                    this.close_font_picker(cx);
                } else {
                    this.open_font_picker(window, cx);
                }
            }));
        body = body.child(label("FONT")).child(tile);
        // its weights (only those it has); the renderer's own sans-serif: regular or bold
        match (&t.font, self.fonts.catalog.clone()) {
            (Some(f), Some(catalog)) => {
                let have = weights_of(&catalog, &f.family);
                if have.len() > 1 {
                    let options: Vec<(&'static str, u16)> = have.iter().map(|w| (weight_name(*w), *w)).collect();
                    let now = have.iter().copied().min_by_key(|w| w.abs_diff(f.weight)).unwrap_or(f.weight);
                    body = body.child(self.chips_dyn(
                        ("ed-fweight", 0),
                        &options,
                        now,
                        move |this, w, cx| {
                            let family = this.seq().and_then(|s| s.clip(clip)).and_then(|c| match &c.content {
                                Some(Content::Text(t)) => t.font.as_ref().map(|f| f.family.clone()),
                                _ => None,
                            });
                            if let Some(family) = family {
                                this.set_font(clip, Some(FontRef::new(family, w)), cx);
                            }
                        },
                        cx,
                    ));
                }
            }
            (None, _) => {
                body = body.child(self.chips(
                    "ed-tbold",
                    &[("Regular", false), ("Bold", true)],
                    t.bold,
                    move |this, v, cx| this.restyle_text(clip, |t| t.bold = v, cx),
                    cx,
                ));
            }
            _ => {}
        }
        if open {
            let card = self.font_picker(t, cx);
            body = body.child(
                div().relative().w_full().h_0().child(
                    div().absolute().top(px(-60.)).left(px(-16.)).size_0().child(
                        deferred(
                            anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(
                                div()
                                    .occlude()
                                    .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_font_picker(cx)))
                                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                                        if ev.keystroke.key == "escape" {
                                            this.close_font_picker(cx);
                                            cx.stop_propagation();
                                        }
                                    }))
                                    .child(card),
                            ),
                        )
                        .with_priority(1),
                    ),
                ),
            );
        }
        body
    }

    /// The picker: search, categories, then the project's fonts, Lightair's, and the whole
    /// catalogue (a list that only lays out the rows in view).
    fn font_picker(&self, t: &TextStyle, cx: &mut Context<Self>) -> AnyElement {
        let query = self.fonts.search.as_ref().map(|i| i.read(cx).value().trim().to_lowercase()).unwrap_or_default();
        let current = t.font.as_ref().map(|f| f.family.clone());
        let mut rows: Vec<Row> = Vec::new();
        if let Some(catalog) = self.fonts.catalog.clone() {
            let category = self.fonts.category;
            let fits = |name: &str| {
                let fam = catalog.family(name);
                (query.is_empty() || name.to_lowercase().contains(&query))
                    && category.is_none_or(|c| fam.is_some_and(|f| f.category == c))
            };
            let shipped: Vec<&str> = bundled::FAMILIES.iter().copied().filter(|f| *f != bundled::EMOJI).collect();
            let here = |name: &str| shipped.contains(&name) || self.fonts.cached.contains(name);
            if query.is_empty() && category.is_none() {
                rows.push(Row::Default);
            }
            let project: Vec<String> = self.project_families().into_iter().filter(|f| fits(f)).collect();
            if !project.is_empty() {
                rows.push(Row::Head("In this project", None));
                for f in project {
                    rows.push(Row::Family { here: here(&f), name: f.into() });
                }
            }
            let ours: Vec<&str> = shipped.iter().copied().filter(|f| fits(f)).collect();
            if !ours.is_empty() {
                rows.push(Row::Head("Lightair’s fonts", Some(ours.len())));
                for f in ours {
                    rows.push(Row::Family { name: f.into(), here: true });
                }
            }
            let all: Vec<&str> = catalog.families.iter().map(|f| f.name.as_str()).filter(|f| fits(f)).collect();
            if !all.is_empty() {
                rows.push(Row::Head("All fonts", Some(all.len())));
                for f in all {
                    rows.push(Row::Family { here: here(f), name: f.to_string().into() });
                }
            }
        }
        let previews = Arc::new(self.fonts.previews.clone());
        let downloading = Arc::new(self.fonts.downloading.clone());
        let rows = Arc::new(rows);
        let me = cx.entity().downgrade();
        let count = rows.len();
        let list = {
            let rows = rows.clone();
            uniform_list("ed-font-list", count, move |range, _, _| {
                range
                    .map(|i| match &rows[i] {
                        Row::Head(name, n) => div()
                            .w_full()
                            .h(px(ROW))
                            .px_2()
                            .pt_3()
                            .flex()
                            .items_end()
                            .gap_1p5()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tok::text_secondary())
                            .child(*name)
                            .children(n.map(|n| {
                                div()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(tok::text_tertiary())
                                    .child(n.to_string())
                            }))
                            .into_any_element(),
                        Row::Default => {
                            let me = me.clone();
                            div()
                                .id(("ed-font-row", i))
                                .w_full()
                                .h(px(ROW))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|d| d.bg(tok::bg_selected()))
                                .text_size(px(13.))
                                .child(div().flex_1().child("Default"))
                                .when(current.is_none(), |d| {
                                    d.bg(tok::bg_selected()).child(ui::icon("check").size(px(14.)))
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = me.update(cx, |this, cx| this.pick_family(None, cx));
                                })
                                .into_any_element()
                        }
                        Row::Family { name, here } => {
                            let on = current.as_deref() == Some(name.as_ref());
                            let me = me.clone();
                            let pick = name.to_string();
                            let face = match previews.get(name.as_ref()) {
                                Some(p) if *here => {
                                    div().h(px(20.)).child(img(p.clone()).h(px(20.)).object_fit(ObjectFit::Contain))
                                }
                                _ => div().text_size(px(13.)).child(name.clone()),
                            };
                            div()
                                .id(("ed-font-row", i))
                                .w_full()
                                .h(px(ROW))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|d| d.bg(tok::bg_selected()))
                                .when(on, |d| d.bg(tok::bg_selected()))
                                .child(div().flex_1().min_w_0().overflow_hidden().child(face))
                                .map(|d| {
                                    if downloading.contains(name.as_ref()) {
                                        d.child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(tok::text_secondary())
                                                .child("Downloading…"),
                                        )
                                    } else if on {
                                        d.child(ui::icon("check").size(px(14.)))
                                    } else if !*here {
                                        d.child(ui::icon("download").size(px(13.)).text_color(tok::text_tertiary()))
                                    } else {
                                        d
                                    }
                                })
                                .on_click(move |_, _, cx| {
                                    let _ = me.update(cx, |this, cx| this.pick_family(Some(pick.clone()), cx));
                                })
                                .into_any_element()
                        }
                    })
                    .collect()
            })
            .track_scroll(&self.fonts.list)
            .flex_1()
            .min_h_0()
        };
        let total = self.fonts.catalog.as_ref().map_or(0, |c| c.families.len());
        let mut chips = div().flex().gap_1();
        for (n, (name, cat)) in CATEGORIES.into_iter().enumerate() {
            let on = self.fonts.category == cat;
            chips = chips.child(
                div()
                    .id(("ed-font-cat", n))
                    .flex_none()
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(11.))
                    .border_1()
                    .border_color(if on { tok::border_strong() } else { tok::border() })
                    .when(on, |d| d.bg(tok::bg_selected()))
                    .text_size(px(11.))
                    .text_color(if on { tok::text() } else { tok::text_secondary() })
                    .cursor_pointer()
                    .hover(|d| d.text_color(tok::text()))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.fonts.category = cat;
                        this.fonts.list.scroll_to_item(0, ScrollStrategy::Top);
                        cx.notify();
                    })),
            );
        }
        let search = self.fonts.search.as_ref().map(|input| {
            TextInput::new(input)
                .small()
                .cleanable(true)
                .prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary()))
        });
        div()
            .w(px(320.))
            .h(px(520.))
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_color(tok::text())
            .child(
                div()
                    .flex_none()
                    .p_3()
                    .pb_1p5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(search)
                    .child(div().id("ed-font-cats").overflow_x_scroll().child(chips)),
            )
            .child(div().flex_1().min_h_0().px_1().pb_2().flex().flex_col().map(|d| {
                if self.fonts.catalog.is_none() {
                    d.child(div().p_3().child(line("Reading the fonts…")))
                } else if count == 0 {
                    d.child(div().p_3().child(line(format!("No fonts match “{query}”."))))
                } else {
                    d.child(list)
                }
            }))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(tok::border())
                    .flex()
                    .items_center()
                    .child(div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(format!("{total} fonts")))
                    .child(crate::ui::info("ed-font-hint", "Lightair’s fonts are on every device. Others download the first time they’re used, on any device that opens the project. Each font’s licence lets you use it in videos.")),
            )
            .into_any_element()
    }
}
