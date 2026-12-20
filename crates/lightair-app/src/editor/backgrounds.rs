//! What's behind the pictures (the canvas inspector): the swatch row, the full picker (More…),
//! the custom background editor, and My backgrounds, kept per user so every project can use them.
//!
//! Every swatch is drawn by `Gradient::raster`, as the renderer draws the canvas, so a swatch
//! looks like what the canvas shows. Swatches are made on a thread, once, into the data folder's
//! cache (as the looks' thumbnails are), and drawn from there: a draw never rasterises one.

use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use super::*;
use lightair_render::sequence::{Background, Frame, Gradient, GradientKind};

/// The swatches' cache (the version: made anew when how they're drawn changes).
fn swatch_dir() -> PathBuf {
    lightair_platform::paths::data_dir().join("cache").join("backgrounds").join("v2")
}

/// Where My backgrounds and the last used are kept (per user, beside the preferences).
fn saved_file() -> PathBuf {
    lightair_platform::paths::data_dir().join("editor").join("backgrounds.json")
}

/// A swatch to make: a gradient, or a frame around a sample picture (the Frames cards).
#[derive(Clone)]
enum Job {
    Gradient(Gradient),
    Frame(Frame),
    /// A picture file, covering the swatch.
    Picture(String),
}

/// A swatch asked for: its key, what it shows, its size in pixels.
type Wanted = (u64, Job, (u32, u32));

/// One of My backgrounds: its name and what it is (a gradient or a colour).
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Saved {
    pub(super) name: String,
    pub(super) background: Background,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct SavedFile {
    #[serde(default)]
    mine: Vec<Saved>,
    #[serde(default)]
    recent: Vec<Background>,
}

/// Solid colours the picker offers: black, greys, white.
const SOLIDS: [u32; 6] = [0x000000, 0x1C1C1E, 0x3A3A3C, 0x8E8E93, 0xE5E5EA, 0xFFFFFF];

/// Colours a stop can take with one click (the text and shapes' palette, plus neutrals).
const STOP_COLOURS: [u32; 12] = [
    0xFFFFFF, 0xE5E5EA, 0x3A3A3C, 0x000000, 0xFACC15, 0xF97316, 0xF43F5E, 0xD7267A, 0xA855F7, 0x4D5BF0, 0x13A3A0,
    0x22C55E,
];

/// The popover open beside the inspector.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Open {
    More,
    Edit,
}

/// The custom background being made: its gradient (one stop when solid), the stop picked,
/// and the hex field.
pub(super) struct Editing {
    solid: bool,
    gradient: Gradient,
    stop: usize,
    hex: Entity<InputState>,
    /// A stop being dragged along the bar.
    dragging: Option<usize>,
}

/// The canvas inspector's backgrounds: the swatches made, My backgrounds, what's open.
pub(super) struct Backgrounds {
    dir: PathBuf,
    /// Swatch files made (by key), and those being made.
    ready: HashSet<u64>,
    making: RefCell<HashSet<u64>>,
    /// Swatches a draw asked for that aren't made yet.
    wanted: RefCell<Vec<Wanted>>,
    pub(super) mine: Vec<Saved>,
    recent: Vec<Background>,
    pub(super) open: Option<Open>,
    editing: Option<Editing>,
    /// One of My backgrounds being renamed.
    renaming: Option<(usize, Entity<InputState>)>,
    /// The gradient bar's bounds (for clicks and drags along it), as last laid out.
    bar: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
}

impl Backgrounds {
    pub(super) fn new() -> Backgrounds {
        let saved: SavedFile =
            std::fs::read(saved_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Backgrounds {
            dir: swatch_dir(),
            ready: HashSet::new(),
            making: RefCell::new(HashSet::new()),
            wanted: RefCell::new(Vec::new()),
            mine: saved.mine,
            recent: saved.recent,
            open: None,
            editing: None,
            renaming: None,
            bar: Default::default(),
        }
    }

    /// My backgrounds and the last used, written (on a thread: the draw never waits on it).
    fn save(&self) {
        let file = SavedFile { mine: self.mine.clone(), recent: self.recent.clone() };
        std::thread::spawn(move || {
            let path = saved_file();
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(b) = serde_json::to_vec_pretty(&file) {
                let tmp = path.with_extension("tmp");
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(tmp, path);
                }
            }
        });
    }

    /// A swatch's picture of `g` at `size` pixels, if it's made (else asked for).
    fn picture(&self, g: &Gradient, size: (u32, u32)) -> Option<PathBuf> {
        let key = swatch_key(g, size);
        let path = self.dir.join(format!("{key:016x}.png"));
        if self.ready.contains(&key) {
            return Some(path);
        }
        if self.making.borrow_mut().insert(key) {
            self.wanted.borrow_mut().push((key, Job::Gradient(g.tidy()), size));
        }
        None
    }

    /// A swatch's picture of `bg` at `size` pixels (a gradient, or a picture file), if it's made
    /// (else asked for).
    fn face(&self, bg: &Background, size: (u32, u32)) -> Option<PathBuf> {
        if let Background::Picture { path } = bg {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ("picture", path, size).hash(&mut h);
            let key = h.finish();
            let file = self.dir.join(format!("{key:016x}.png"));
            if self.ready.contains(&key) {
                return Some(file);
            }
            if self.making.borrow_mut().insert(key) {
                self.wanted.borrow_mut().push((key, Job::Picture(path.clone()), size));
            }
            return None;
        }
        self.picture(&bg.gradient()?, size)
    }

    /// A Frames card's picture of `frame` (around a sample picture) at `size` pixels, if it's
    /// made (else asked for).
    pub(super) fn frame_picture(&self, frame: &Frame, size: (u32, u32)) -> Option<PathBuf> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "frame".hash(&mut h);
        format!("{:?}", (frame.kind, frame.colour, frame.shadow, frame.dark)).hash(&mut h);
        size.hash(&mut h);
        let key = h.finish();
        let path = self.dir.join(format!("{key:016x}.png"));
        if self.ready.contains(&key) {
            return Some(path);
        }
        if self.making.borrow_mut().insert(key) {
            self.wanted.borrow_mut().push((key, Job::Frame(frame.clone()), size));
        }
        None
    }

    /// Remembers `bg` as just used (the inspector's row shows the last three).
    fn used(&mut self, bg: &Option<Background>) {
        let Some(bg) = bg.clone().filter(|b| b.gradient().is_some()) else { return };
        let bg = canonical(bg);
        self.recent.retain(|b| *b != bg);
        self.recent.insert(0, bg);
        self.recent.truncate(6);
        self.save();
    }
}

/// A backdrop by name, as the gradient it draws (so the same preset is one swatch).
fn canonical(bg: Background) -> Background {
    match &bg {
        Background::Backdrop { .. } => bg.gradient().map_or(bg, |gradient| Background::Gradient { gradient }),
        _ => bg,
    }
}

fn swatch_key(g: &Gradient, size: (u32, u32)) -> u64 {
    let g = g.tidy();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (g.kind == GradientKind::Radial).hash(&mut h);
    g.angle.to_bits().hash(&mut h);
    for (p, c) in &g.stops {
        p.to_bits().hash(&mut h);
        c.hash(&mut h);
    }
    size.hash(&mut h);
    h.finish()
}

/// Makes the swatches asked for (those not already in the cache): their keys, as made.
fn make_swatches(dir: PathBuf, wanted: Vec<Wanted>) -> Vec<u64> {
    let _ = std::fs::create_dir_all(&dir);
    wanted
        .into_iter()
        .filter_map(|(key, g, (w, h))| {
            let path = dir.join(format!("{key:016x}.png"));
            if !path.exists() {
                let px = match &g {
                    Job::Gradient(g) => g.raster(w, h),
                    Job::Frame(f) => {
                        let sample = Background::preset("Aurora").unwrap_or_else(|| Gradient::two(0x4D5BF0, 0xA040F0));
                        lightair_render::frames::preview(f, card_aspect(f.kind), &sample, w, h)?
                    }
                    Job::Picture(path) => Background::Picture { path: path.clone() }.raster(w, h)?,
                };
                let img = image::RgbaImage::from_raw(w, h, px)?;
                let tmp = path.with_extension("tmp.png");
                img.save(&tmp).ok()?;
                std::fs::rename(&tmp, &path).ok()?;
            }
            Some(key)
        })
        .collect()
}

/// The sample picture's shape in a Frames card: phones upright, the rest wide.
fn card_aspect(kind: lightair_render::sequence::FrameKind) -> f32 {
    use lightair_render::sequence::FrameKind;
    if matches!(kind, FrameKind::Phone | FrameKind::PhonePlain) { 9.0 / 16.0 } else { 16.0 / 9.0 }
}

fn rgb_of(c: u32) -> Hsla {
    rgb(c).into()
}

fn hex_text(c: u32) -> String {
    format!("#{:06X}", c & 0xFF_FF_FF)
}

/// What a background is called (its preset's name, a saved one's, a colour's hex).
fn name_of(bg: &Option<Background>, mine: &[Saved]) -> String {
    let Some(b) = bg else { return "None".into() };
    if let Some(s) = mine.iter().find(|s| canonical(s.background.clone()) == canonical(b.clone())) {
        return s.name.clone();
    }
    match b {
        Background::Color { color } => match *color {
            0x000000 => "Black".into(),
            0xFFFFFF => "White".into(),
            c => hex_text(c),
        },
        Background::Blur { .. } => "Blurred picture".into(),
        Background::Picture { path } => std::path::Path::new(path)
            .file_stem()
            .map_or_else(|| "Picture".into(), |n| n.to_string_lossy().into_owned()),
        _ => b.preset_name().map_or("Custom".into(), str::to_string),
    }
}

/// Whether `a` (a swatch) is what's on the canvas, `b`.
fn same(a: &Option<Background>, b: &Option<Background>) -> bool {
    match (a, b) {
        (Some(Background::Blur { .. }), Some(Background::Blur { .. })) => true,
        (Some(x), Some(y)) => canonical(x.clone()) == canonical(y.clone()),
        (None, None) => true,
        _ => false,
    }
}

/// A selection ring's colour as it's chosen or let go (easing), and whether it's moving.
pub(super) fn ring(id: &ElementId, on: bool) -> (Hsla, bool) {
    let now = std::time::Instant::now();
    let e = ui::motion::remembered(id, if on { 1.0 } else { 0.0 }, now);
    (ui::motion::mix_color(tok::border(), tok::text(), e.value(now)), e.moving(now))
}

impl EditSession {
    /// Swatches the last draw asked for: made on a thread.
    pub(super) fn want_swatches(&mut self) {
        let wanted = std::mem::take(&mut *self.backgrounds.wanted.borrow_mut());
        if wanted.is_empty() {
            return;
        }
        let (dir, tx) = (self.backgrounds.dir.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Done::Swatches(make_swatches(dir, wanted)));
        });
    }

    /// Swatches this draw asked for, made after it (on a thread).
    pub(super) fn kick_swatches(&self, cx: &mut Context<Self>) {
        if !self.backgrounds.wanted.borrow().is_empty() {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |this, _| this.want_swatches());
            })
            .detach();
        }
    }

    pub(super) fn take_swatches(&mut self, keys: Vec<u64>, cx: &mut Context<Self>) {
        for k in keys {
            self.backgrounds.making.get_mut().remove(&k);
            self.backgrounds.ready.insert(k);
        }
        cx.notify();
    }

    /// What the picker is for: a take's backdrop while its Screen tab is shown, else the
    /// canvas's background.
    fn bg_take(&self) -> Option<Id> {
        if self.tab != InspectorTab::Screen {
            return None;
        }
        let picked = self.picked_clips();
        let [id] = picked.as_slice() else { return None };
        let c = self.seq()?.clip(*id)?;
        self.medium(c.media).filter(|m| m.studio_take.is_some()).map(|m| m.id)
    }

    /// What it shows now: the take's backdrop, or the canvas's background.
    pub(super) fn bg_current(&self) -> Option<Background> {
        match self.bg_take() {
            Some(mid) => self.medium(mid).and_then(|m| self.look_of(m).backdrop_now()),
            None => self.seq().and_then(|s| s.background.clone()),
        }
    }

    /// The background set (one undo step, unless the editor holds it open): a take's backdrop
    /// (a picture copied into the take first), or the canvas's.
    pub(super) fn set_background(&mut self, bg: Option<Background>, cx: &mut Context<Self>) {
        self.backgrounds.used(&bg);
        match self.bg_take() {
            Some(mid) => match bg {
                Some(Background::Picture { path }) => self.set_picture(mid, Some(path.into()), cx),
                bg => self.change_look(mid, |e| e.set_backdrop(bg), cx),
            },
            None => self.change(|s| s.background = bg, cx),
        }
    }

    /// A swatch: `bg`'s picture (or a glyph), its name on hover, the ring when it's on.
    fn bg_swatch(
        &self,
        id: impl Into<ElementId>,
        bg: Option<Background>,
        glyph: Option<&'static str>,
        size: f32,
    ) -> Stateful<Div> {
        let id: ElementId = id.into();
        let current = self.bg_current();
        let on = !matches!(glyph, Some("ellipsis" | "plus" | "image-plus")) && same(&bg, &current);
        let (ring_colour, moving) = ring(&id, on);
        let px_size = (size * 2.0).round() as u32;
        let face = match (&bg, glyph) {
            (_, Some(g)) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(if matches!(bg, Some(Background::Blur { .. })) { rgb(0x3A3550).into() } else { tok::bg_raised() })
                .child(ui::icon(g).size(px(13.)).text_color(tok::text_secondary())),
            (Some(Background::Color { color }), None) => div().size_full().bg(rgb_of(*color)),
            (Some(b), None) => match self.backgrounds.face(b, (px_size, px_size)) {
                Some(p) => div().size_full().child(img(p).size_full()),
                None => div().size_full().bg(tok::bg_raised()),
            },
            (None, None) => div().size_full(),
        };
        let name = match glyph {
            Some("ellipsis") => "More…".to_string(),
            Some("plus") => "New background…".to_string(),
            _ => name_of(&bg, &self.backgrounds.mine),
        };
        div()
            .id(id)
            .size(px(size))
            .flex_none()
            .rounded(px(6.))
            .p(px(2.))
            .border_2()
            .border_color(if on { ring_colour } else { rgba(0x00000000).into() })
            .when(!on, |d| d.hover(|d| d.border_color(tok::border())))
            .cursor_pointer()
            .tooltip(ui::tip(name))
            .child(div().size_full().rounded(px(4.)).overflow_hidden().child(face))
            .child(ui::motion::ticking(moving))
    }

    /// With nothing picked, the inspector's "Behind the pictures": the current one (with
    /// Edit…), a row of swatches and More…, and the popover open beside it.
    pub(super) fn background_section(&self, cx: &mut Context<Self>) -> Div {
        if self.seq().is_none() {
            return div();
        }
        let take = self.bg_take().is_some();
        let current = self.bg_current();
        let mine = &self.backgrounds.mine;
        // the current one: a slim tile with its name and Edit…
        let tile_face = match &current {
            Some(Background::Color { color }) => div().size_full().bg(rgb_of(*color)),
            Some(b @ (Background::Backdrop { .. } | Background::Gradient { .. } | Background::Picture { .. })) => {
                match self.backgrounds.face(b, (560, 80)) {
                    Some(p) => div().size_full().child(img(p).size_full()),
                    None => div().size_full().bg(tok::bg_raised()),
                }
            }
            _ => div().size_full().bg(tok::bg_canvas_well()),
        };
        let light = match &current {
            Some(Background::Color { color }) => luma(*color) > 0.6,
            Some(b) => b.gradient().is_some_and(|g| {
                luma(g.stops.iter().map(|s| s.1).sum::<u32>() / g.stops.len().max(1) as u32) > 0.6
                    && g.stops.iter().all(|s| luma(s.1) > 0.45)
            }),
            None => false,
        };
        let ink: Hsla = if light { rgb(0x111111).into() } else { rgb(0xFFFFFF).into() };
        let editable = matches!(
            current,
            Some(Background::Color { .. } | Background::Backdrop { .. } | Background::Gradient { .. })
        );
        let tile = div()
            .relative()
            .h(px(40.))
            .w_full()
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(tok::border())
            .child(div().absolute().inset_0().child(tile_face))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .px_2p5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if current.is_some() { ink } else { tok::text_secondary() })
                            .child(name_of(&current, mine)),
                    )
                    .when(editable, |d| {
                        d.child(
                            div()
                                .id("ed-bg-edit")
                                .flex_none()
                                .h(px(24.))
                                .px_2()
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .gap_1()
                                .bg(if light { rgba(0xFFFFFF99) } else { rgba(0x00000073) })
                                .hover(|d| d.bg(if light { rgba(0xFFFFFFCC) } else { rgba(0x000000A6) }))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(ink)
                                .child(ui::icon("pencil").size(px(12.)).text_color(ink))
                                .child("Edit…")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_background_editor(None, window, cx)),
                                ),
                        )
                    }),
            );
        // the row: none, blur (a canvas's: it's made of the picture under it), black, white, the
        // last three used, More…
        let basics: Vec<(Option<Background>, Option<&'static str>)> = [
            (None, Some("ban")),
            (Some(Background::Blur { amount: 0.6, dim: 0.3 }), Some("droplet")),
            (Some(Background::Color { color: 0x000000 }), None),
            (Some(Background::Color { color: 0xFFFFFF }), None),
        ]
        .into_iter()
        .filter(|(b, _)| !(take && matches!(b, Some(Background::Blur { .. }))))
        .collect();
        let mut recent: Vec<Background> = Vec::new();
        if let Some(c) = current.clone().filter(|c| c.gradient().is_some()) {
            recent.push(canonical(c));
        }
        let defaults = if take { ["Twilight", "Tide", "Slate"] } else { ["Dusk", "Ocean", "Studio"] };
        let defaults = defaults.iter().filter_map(|n| Background::of_preset(n));
        let wanted = if take { 4 } else { 3 };
        for b in self.backgrounds.recent.iter().cloned().chain(defaults) {
            if recent.len() >= wanted {
                break;
            }
            if !recent.contains(&b) {
                recent.push(b);
            }
        }
        let mut row = div().w_full().flex().justify_between().gap_1();
        for (n, (bg, glyph)) in basics.into_iter().enumerate() {
            let pick = bg.clone();
            row = row.child(
                self.bg_swatch(("ed-bg-row", n), bg, glyph, 28.)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_background(pick.clone(), cx))),
            );
        }
        for (n, bg) in recent.into_iter().enumerate() {
            let pick = Some(bg.clone());
            row = row.child(
                self.bg_swatch(("ed-bg-recent", n), Some(bg), None, 28.)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_background(pick.clone(), cx))),
            );
        }
        let more_open = self.backgrounds.open == Some(Open::More);
        row = row.child(self.bg_swatch("ed-bg-more", None, Some("ellipsis"), 28.).on_click(cx.listener(
            move |this, _, _, cx| {
                this.close_background_popover(cx);
                if !more_open {
                    this.backgrounds.open = Some(Open::More);
                }
                cx.notify();
            },
        )));
        let popover = self.backgrounds.open.map(|open| {
            let card = match open {
                Open::More => self.background_picker(cx),
                Open::Edit => self.background_editor(cx),
            };
            div().relative().w_full().h_0().child(
                div().absolute().top(px(-110.)).left(px(-16.)).size_0().child(
                    deferred(
                        anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(
                            div()
                                .occlude()
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_background_popover(cx)))
                                .child(card),
                        ),
                    )
                    .with_priority(1),
                ),
            )
        });
        self.kick_swatches(cx);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(if take {
                label_hint("BACKDROP", "What's behind the take, around its rounded, shadowed edge.")
            } else {
                label_hint(
                    "BEHIND THE PICTURES",
                    "What fills the frame where the pictures don't cover it. Each swatch is what the canvas shows.",
                )
            })
            .child(tile)
            .child(row)
            .children(popover)
    }

    /// The popover's card.
    fn popover_card(width: f32) -> Div {
        div()
            .w(px(width))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_color(tok::text())
    }

    /// More…: every background, in groups.
    fn background_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let group = |name: &'static str| {
            div().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(tok::text_secondary()).child(name)
        };
        let grid = || div().grid().grid_cols(7).gap(px(6.));
        let mut card = Self::popover_card(300.);
        // basic (the blur is a canvas's: it's made of the picture under it)
        let take = self.bg_take().is_some();
        let mut g = grid();
        for (n, (bg, glyph)) in [(None, "ban"), (Some(Background::Blur { amount: 0.6, dim: 0.3 }), "droplet")]
            .into_iter()
            .filter(|(b, _)| !(take && b.is_some()))
            .enumerate()
        {
            g = g.child(self.bg_swatch(("ed-bgp-basic", n), bg.clone(), Some(glyph), 34.).on_click(pick(bg, cx)));
        }
        card = card.child(div().flex().flex_col().gap_1p5().child(group("Basic")).child(g));
        // solid colours, and a colour of one's own
        let mut g = grid();
        for (n, c) in SOLIDS.iter().enumerate() {
            let bg = Some(Background::Color { color: *c });
            g = g.child(self.bg_swatch(("ed-bgp-solid", n), bg.clone(), None, 34.).on_click(pick(bg, cx)));
        }
        g = g.child(self.bg_swatch("ed-bgp-solid-new", None, Some("plus"), 34.).on_click(cx.listener(
            |this, _, window, cx| {
                let c = match this.bg_current() {
                    Some(Background::Color { color }) => color,
                    _ => 0x3A3A3C,
                };
                this.open_background_editor(Some(Background::Color { color: c }), window, cx)
            },
        )));
        card = card.child(div().flex().flex_col().gap_1p5().child(group("Solid")).child(g));
        // mine
        let mut g = grid();
        for (n, s) in self.backgrounds.mine.iter().enumerate() {
            let bg = Some(s.background.clone());
            let me = cx.entity().downgrade();
            let (a, b) = (me.clone(), me);
            g = g.child(self.bg_swatch(("ed-bgp-mine", n), bg.clone(), None, 34.).on_click(pick(bg, cx)).context_menu(
                move |menu, _, _| {
                    let (a, b) = (a.clone(), b.clone());
                    menu.item(PopupMenuItem::new("Rename…").icon(ui::icon("pencil")).on_click(move |_, w, cx| {
                        let _ = a.update(cx, |this, cx| this.start_renaming_background(n, w, cx));
                    }))
                    .item(PopupMenuItem::new("Delete").icon(ui::icon("trash")).on_click(
                        move |_, _, cx| {
                            let _ = b.update(cx, |this, cx| this.delete_background(n, cx));
                        },
                    ))
                },
            ));
        }
        g = g.child(self.bg_swatch("ed-bgp-mine-new", None, Some("plus"), 34.).on_click(cx.listener(
            |this, _, window, cx| {
                let start = this
                    .bg_current()
                    .filter(|b| b.gradient().is_some())
                    .or_else(|| Background::of_preset("Aurora"));
                this.open_background_editor(start, window, cx)
            },
        )));
        let title = match &self.backgrounds.renaming {
            Some((_, input)) => div().child(TextInput::new(input).xsmall()),
            None => group("My backgrounds"),
        };
        card = card.child(div().flex().flex_col().gap_1p5().child(title).child(g));
        // the presets, in their groups
        for gname in Background::GROUPS {
            let mut g = grid();
            for (n, p) in Background::PRESETS.iter().enumerate().filter(|(_, p)| p.group == *gname) {
                let bg = Some(Background::Gradient { gradient: p.gradient() });
                g = g.child(self.bg_swatch(("ed-bgp-preset", n), bg.clone(), None, 34.).on_click(pick(bg, cx)));
            }
            card = card.child(div().flex().flex_col().gap_1p5().child(group(gname)).child(g));
        }
        // pictures (last: the wallpapers take longest to draw): one of one's own, and the computer's wallpapers
        let mut g = grid();
        let pictures: Vec<Background> = super::take_look::wallpapers()
            .into_iter()
            .map(|p| Background::Picture { path: p.to_string_lossy().into_owned() })
            .collect();
        for (n, bg) in pictures.into_iter().enumerate() {
            let bg = Some(bg);
            g = g.child(self.bg_swatch(("ed-bgp-picture", n), bg.clone(), None, 34.).on_click(pick(bg, cx)));
        }
        g = g.child(self.bg_swatch("ed-bgp-picture-new", None, Some("image-plus"), 34.).on_click(cx.listener(
            |this, _, window, cx| {
                this.close_background_popover(cx);
                let picked = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Choose".into()),
                });
                cx.spawn_in(window, async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = picked.await
                        && let Some(p) = paths.into_iter().next()
                    {
                        let bg = Some(Background::Picture { path: p.to_string_lossy().into_owned() });
                        let _ = this.update_in(cx, |this, _, cx| this.set_background(bg, cx));
                    }
                })
                .detach();
            },
        )));
        card = card.child(div().flex().flex_col().gap_1p5().child(group("Pictures")).child(g));
        div()
            .id("ed-bg-picker")
            .max_h(px(560.))
            .rounded(px(10.))
            .shadow_lg()
            .scroll_y("ed-bg-picker")
            .child(card)
            .into_any_element()
    }

    /// Opens the custom editor on `start` (or what the canvas has).
    pub(super) fn open_background_editor(
        &mut self,
        start: Option<Background>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_background_popover(cx);
        let bg = start.or_else(|| self.bg_current()).or_else(|| Background::of_preset("Aurora"));
        let (solid_, gradient) = match &bg {
            Some(Background::Color { color }) => {
                (true, Gradient { kind: GradientKind::Linear, angle: 135.0, stops: vec![(0.0, *color), (1.0, *color)] })
            }
            Some(b) => (false, b.gradient().unwrap_or_else(|| Gradient::two(0x2B1B4A, 0xE0603A)).tidy()),
            None => (false, Gradient::two(0x2B1B4A, 0xE0603A)),
        };
        let hex = cx.new(|cx| InputState::new(window, cx));
        let first = gradient.stops.first().map_or(0, |s| s.1);
        hex.update(cx, |s, cx| s.set_value(hex_text(first), window, cx));
        let sub = cx.subscribe_in(&hex, window, |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let typed = input.read(cx).value().to_string();
                if let Some(c) = parse_hex(&typed) {
                    this.edit_background(
                        |e| {
                            let i = e.stop.min(e.gradient.stops.len() - 1);
                            e.gradient.stops[i].1 = c;
                        },
                        cx,
                    );
                }
            }
        });
        self._subscriptions.push(sub);
        // the live changes are one undo step, made when the editor closes
        <Self as crate::number_field::Host>::begin_gesture(self, cx);
        self.backgrounds.editing = Some(Editing { solid: solid_, gradient, stop: 0, hex, dragging: None });
        self.backgrounds.open = Some(Open::Edit);
        self.apply_editing(cx);
    }

    /// Closes the popover (the editor's changes become one undo step).
    pub(super) fn close_background_popover(&mut self, cx: &mut Context<Self>) {
        if self.backgrounds.open.take() == Some(Open::Edit) {
            let bg = self.bg_current();
            self.backgrounds.used(&bg);
            <Self as crate::number_field::Host>::end_gesture(self, cx);
        }
        self.backgrounds.editing = None;
        self.backgrounds.renaming = None;
        cx.notify();
    }

    /// The editor's background on the canvas, live.
    fn apply_editing(&mut self, cx: &mut Context<Self>) {
        let Some(e) = &self.backgrounds.editing else { return };
        let bg = if e.solid {
            Background::Color { color: e.gradient.stops.get(e.stop).or(e.gradient.stops.first()).map_or(0, |s| s.1) }
        } else {
            Background::Gradient { gradient: e.gradient.tidy() }
        };
        match self.bg_take() {
            Some(mid) => self.change_look(mid, |e| e.set_backdrop(Some(bg)), cx),
            None => self.change(|s| s.background = Some(bg), cx),
        }
    }

    /// A change to the gradient being made, shown on the canvas at once.
    fn edit_background(&mut self, f: impl FnOnce(&mut Editing), cx: &mut Context<Self>) {
        let Some(e) = &mut self.backgrounds.editing else { return };
        f(e);
        // stops kept in order, the picked one followed
        let picked = e.gradient.stops.get(e.stop).copied();
        e.gradient.stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(p) = picked {
            e.stop = e.gradient.stops.iter().position(|s| *s == p).unwrap_or(0);
        }
        self.apply_editing(cx);
    }

    /// The stop `i` picked: its colour in the hex field.
    fn pick_stop(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = &mut self.backgrounds.editing else { return };
        e.stop = i.min(e.gradient.stops.len().saturating_sub(1));
        let c = e.gradient.stops[e.stop].1;
        e.hex.update(cx, |s, cx| s.set_value(hex_text(c), window, cx));
        cx.notify();
    }

    /// Where `x` (window points) is along the gradient bar, 0..1.
    fn along_bar(&self, x: Pixels) -> f32 {
        let b = self.backgrounds.bar.get();
        let w = f32::from(b.size.width).max(1.0);
        ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0)
    }

    /// The custom background editor.
    fn background_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(e) = &self.backgrounds.editing else { return div().into_any_element() };
        let kind = if e.solid {
            0
        } else if e.gradient.kind == GradientKind::Radial {
            2
        } else {
            1
        };
        let kinds = self.segmented(
            "ed-bge-kind".into(),
            &[("Solid", 0), ("Linear", 1), ("Radial", 2)],
            kind,
            |this, v, cx| {
                this.edit_background(
                    |e| {
                        e.solid = v == 0;
                        e.gradient.kind = if v == 2 { GradientKind::Radial } else { GradientKind::Linear };
                    },
                    cx,
                )
            },
            cx,
        );
        let stops = e.gradient.stops.clone();
        let picked = e.stop.min(stops.len().saturating_sub(1));
        let mut body = Self::popover_card(280.).child(kinds);
        if !e.solid {
            // the bar: each stretch between two stops a gradient of its own; click to add a stop
            let mut bar = div().relative().h(px(24.)).w_full().rounded(px(6.)).overflow_hidden().flex();
            let first = stops.first().map_or((0.0, 0), |s| *s);
            let last = stops.last().map_or((1.0, 0), |s| *s);
            if first.0 > 0.0 {
                bar = bar.child(div().h_full().w(relative(first.0)).bg(rgb_of(first.1)));
            }
            for w in stops.windows(2) {
                let (a, b) = (w[0], w[1]);
                bar = bar.child(div().h_full().w(relative((b.0 - a.0).max(0.0))).bg(linear_gradient(
                    90.,
                    linear_color_stop(rgb_of(a.1), 0.),
                    linear_color_stop(rgb_of(b.1), 1.),
                )));
            }
            if last.0 < 1.0 {
                bar = bar.child(div().h_full().flex_1().bg(rgb_of(last.1)));
            }
            let cell = self.backgrounds.bar.clone();
            bar = bar.child(canvas(move |b, _, _| cell.set(b), |_, _, _, _| {}).absolute().inset_0());
            let bar = bar.id("ed-bge-bar").cursor_pointer().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    let t = this.along_bar(ev.position.x);
                    let Some(e) = &this.backgrounds.editing else { return };
                    if e.gradient.stops.len() >= Gradient::MAX_STOPS {
                        return;
                    }
                    // the colour already there
                    let raster = Gradient { kind: GradientKind::Linear, angle: 90.0, stops: e.gradient.stops.clone() }
                        .raster(101, 1);
                    let i = (t * 100.0).round() as usize * 4;
                    let c = ((raster[i] as u32) << 16) | ((raster[i + 1] as u32) << 8) | raster[i + 2] as u32;
                    this.edit_background(
                        |e| {
                            e.gradient.stops.push((t, c));
                            e.stop = e.gradient.stops.len() - 1;
                        },
                        cx,
                    );
                    let i = this.backgrounds.editing.as_ref().map_or(0, |e| e.stop);
                    this.pick_stop(i, window, cx);
                }),
            );
            // the stops' dots under it: pick one, drag it along
            let mut dots = div().relative().h(px(16.)).mx(px(7.));
            for (i, (p, c)) in stops.iter().enumerate() {
                let on = i == picked;
                dots = dots.child(
                    div()
                        .id(("ed-bge-stop", i))
                        .absolute()
                        .top_0()
                        .left(relative(*p))
                        .ml(px(-7.))
                        .size(px(14.))
                        .rounded_full()
                        .bg(rgb_of(*c))
                        .border_2()
                        .border_color(if on { tok::text() } else { tok::text_tertiary() })
                        .cursor_grab()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                this.pick_stop(i, window, cx);
                                if let Some(e) = &mut this.backgrounds.editing {
                                    e.dragging = Some(i);
                                }
                                cx.stop_propagation();
                            }),
                        ),
                );
            }
            let remove = (stops.len() > 2).then(|| {
                ui::icon_button("ed-bge-remove", "trash", tok::text_secondary())
                    .tooltip(ui::tip("Remove this stop"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_background(
                            |e| {
                                if e.gradient.stops.len() > 2 {
                                    e.gradient.stops.remove(picked);
                                    e.stop = picked.saturating_sub(1);
                                }
                            },
                            cx,
                        );
                        let i = this.backgrounds.editing.as_ref().map_or(0, |e| e.stop);
                        this.pick_stop(i, window, cx);
                    }))
            });
            let at = stops.get(picked).map_or(0.0, |s| s.0);
            body = body
                .child(div().flex().flex_col().gap_1().child(bar).child(dots))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(24.))
                                .flex_none()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(tok::border())
                                .bg(rgb_of(stops.get(picked).map_or(0, |s| s.1))),
                        )
                        .child(div().flex_1().min_w_0().child(TextInput::new(&e.hex).xsmall()))
                        .children(remove),
                )
                .child(self.stepper(
                    "ed-bge-at",
                    "Place",
                    at * 100.0,
                    "%",
                    1.0,
                    1.0,
                    move |this, v, cx| {
                        this.edit_background(
                            |e| {
                                let i = e.stop.min(e.gradient.stops.len() - 1);
                                e.gradient.stops[i].0 = (v / 100.0).clamp(0.0, 1.0);
                            },
                            cx,
                        )
                    },
                    cx,
                ));
        } else {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(24.))
                            .flex_none()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(tok::border())
                            .bg(rgb_of(stops.get(picked).map_or(0, |s| s.1))),
                    )
                    .child(div().flex_1().min_w_0().child(TextInput::new(&e.hex).xsmall())),
            );
        }
        // a colour with one click
        let mut colours = div().flex().flex_wrap().gap_1p5();
        for (n, c) in STOP_COLOURS.iter().enumerate() {
            let c = *c;
            colours = colours.child(
                div()
                    .id(("ed-bge-col", n))
                    .size(px(18.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(tok::border())
                    .bg(rgb_of(c))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_background(
                            |e| {
                                let i = e.stop.min(e.gradient.stops.len() - 1);
                                e.gradient.stops[i].1 = c;
                                if e.solid {
                                    e.gradient.stops.iter_mut().for_each(|s| s.1 = c);
                                }
                            },
                            cx,
                        );
                        let i = this.backgrounds.editing.as_ref().map_or(0, |e| e.stop);
                        this.pick_stop(i, window, cx);
                    })),
            );
        }
        body = body.child(colours);
        // the angle (linear): eight directions, or any
        if !e.solid && e.gradient.kind == GradientKind::Linear {
            let angle = e.gradient.angle;
            let mut arrows = div().flex().gap(px(2.));
            for (n, (a, icon)) in [
                (0.0, "arrow-up"),
                (45.0, "arrow-up-right"),
                (90.0, "arrow-right"),
                (135.0, "arrow-down-right"),
                (180.0, "arrow-down"),
                (225.0, "arrow-down-left"),
                (270.0, "arrow-left"),
                (315.0, "arrow-up-left"),
            ]
            .into_iter()
            .enumerate()
            {
                let on = (angle - a).abs() < 0.5;
                arrows = arrows.child(
                    div()
                        .id(("ed-bge-dir", n))
                        .size(px(22.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(on, |d| d.bg(tok::bg_selected()))
                        .hover(|d| d.bg(tok::bg_raised()))
                        .child(ui::icon(icon).size(px(13.)).text_color(if on {
                            tok::text()
                        } else {
                            tok::text_secondary()
                        }))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.edit_background(|e| e.gradient.angle = a, cx)),
                        ),
                );
            }
            body = body.child(arrows).child(self.stepper(
                "ed-bge-angle",
                "Angle",
                angle,
                "°",
                1.0,
                1.0,
                |this, v, cx| this.edit_background(|e| e.gradient.angle = v.rem_euclid(360.0), cx),
                cx,
            ));
        }
        let save = Button::new("ed-bge-save")
            .label("Save to My backgrounds")
            .small()
            .primary()
            .on_click(cx.listener(|this, _, _, cx| this.save_background(cx)));
        body = body.child(div().flex().justify_end().child(save));
        // a stop dragged along the bar
        div()
            .id("ed-bge")
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some(i) = this.backgrounds.editing.as_ref().and_then(|e| e.dragging) else { return };
                if !ev.dragging() {
                    if let Some(e) = &mut this.backgrounds.editing {
                        e.dragging = None;
                    }
                    return;
                }
                let t = this.along_bar(ev.position.x);
                this.edit_background(
                    |e| {
                        if let Some(s) = e.gradient.stops.get_mut(i) {
                            s.0 = t;
                        }
                    },
                    cx,
                );
                if let Some(e) = &mut this.backgrounds.editing {
                    e.dragging = Some(e.stop);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if let Some(e) = &mut this.backgrounds.editing {
                        e.dragging = None;
                    }
                }),
            )
            .child(body)
            .into_any_element()
    }

    /// The canvas's background kept in My backgrounds.
    fn save_background(&mut self, cx: &mut Context<Self>) {
        let Some(bg) = self.seq().and_then(|s| s.background.clone()) else { return };
        let bg = canonical(bg);
        if !self.backgrounds.mine.iter().any(|s| s.background == bg) {
            let n = self.backgrounds.mine.len() + 1;
            let mut name = format!("Background {n}");
            let mut k = n;
            while self.backgrounds.mine.iter().any(|s| s.name == name) {
                k += 1;
                name = format!("Background {k}");
            }
            self.backgrounds.mine.push(Saved { name, background: bg });
            self.backgrounds.save();
        }
        self.close_background_popover(cx);
        self.backgrounds.open = Some(Open::More);
        cx.notify();
    }

    fn delete_background(&mut self, n: usize, cx: &mut Context<Self>) {
        if n < self.backgrounds.mine.len() {
            self.backgrounds.mine.remove(n);
            self.backgrounds.save();
        }
        cx.notify();
    }

    fn start_renaming_background(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.backgrounds.mine.get(n).map(|s| s.name.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| s.set_value(name, window, cx));
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let typed = input.read(cx).value().trim().to_string();
                this.backgrounds.renaming = None;
                if !typed.is_empty()
                    && let Some(s) = this.backgrounds.mine.get_mut(n)
                {
                    s.name = typed;
                    this.backgrounds.save();
                }
                cx.notify();
            }
        });
        self._subscriptions.push(sub);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.backgrounds.renaming = Some((n, input));
        self.backgrounds.open = Some(Open::More);
        cx.notify();
    }
}

/// A click that sets the canvas's background to `bg`.
fn pick(bg: Option<Background>, cx: &Context<EditSession>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this: &mut EditSession, _: &ClickEvent, _, cx| this.set_background(bg.clone(), cx))
}

/// How light a colour is (0..1).
fn luma(c: u32) -> f32 {
    let (r, g, b) = (((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32);
    (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0
}

/// "#RRGGBB", "RRGGBB" or "#RGB" → 0xRRGGBB.
fn parse_hex(t: &str) -> Option<u32> {
    let h = t.trim().trim_start_matches('#');
    let full = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 => h.to_string(),
        _ => return None,
    };
    u32::from_str_radix(&full, 16).ok()
}

impl EditSession {
    /// For the check driver: the background picker (`more`), or the editor (`edit`), open.
    pub fn check_backgrounds(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_only(None);
        match what {
            "edit" => self.open_background_editor(None, window, cx),
            "close" => self.close_background_popover(cx),
            "more" => {
                self.backgrounds.open = Some(Open::More);
                cx.notify();
            }
            name => {
                let bg = Background::of_preset(name);
                self.set_background(bg, cx);
            }
        }
    }
}
