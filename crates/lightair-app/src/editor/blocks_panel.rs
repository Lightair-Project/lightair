//! The Blocks panel (docs/plans/editor-compositions-design.md, screen 4): the compositions
//! Lightair ships, in the Text panel's anatomy (search, kind chips, two-up cards). A card is the
//! block's poster frame, drawn once by the web renderer off the window's thread and kept in the
//! cache (`cache/blocks/<hash>.png`); until then it shows the block's name. A click copies the
//! block into the project and adds it at the playhead; a drag puts it on a track.

use std::collections::{BTreeMap, HashMap};

use lightair_render::sequence::Clip;

use super::compositions::Block;
use super::*;

/// The kinds in the order the chips list them; others follow.
const ORDER: [&str; 12] = [
    "lower-thirds",
    "titles",
    "callouts",
    "charts",
    "lists",
    "quotes",
    "maps",
    "social",
    "countdowns",
    "captions",
    "end-cards",
    "transitions",
];

#[derive(Default)]
pub(super) struct BlocksState {
    pub search: Option<Entity<InputState>>,
    pub scroll: ScrollHandle,
    pub width: std::rc::Rc<std::cell::Cell<f32>>,
    /// Each block's poster (by its folder) once looked for, and how many variables it has.
    posters: HashMap<PathBuf, Option<PathBuf>>,
    variables: HashMap<PathBuf, usize>,
    making: bool,
    /// The person's own compositions (Installed), and what they were looked for with (the
    /// workspace, how many compositions the open project has).
    pub installed: Vec<Block>,
    installed_for: Option<(PathBuf, usize)>,
}

impl BlocksState {
    pub fn poster_made(&mut self, folder: PathBuf, picture: Option<PathBuf>, variables: usize) {
        self.posters.insert(folder.clone(), picture);
        self.variables.insert(folder, variables);
    }
}

/// "lower-thirds" as the chips say it: "Lower thirds".
fn kind_title(kind: &str) -> String {
    let s = kind.replace(['-', '_'], " ");
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The blocks by kind, in the chips' order.
fn by_kind(blocks: &[Block]) -> Vec<(String, Vec<Block>)> {
    let mut kinds: Vec<String> = blocks.iter().map(|b| b.kind.clone()).collect();
    kinds.sort_by_key(|k| (ORDER.iter().position(|o| o == k).unwrap_or(ORDER.len()), k.clone()));
    kinds.dedup();
    kinds.into_iter().map(|k| (k.clone(), blocks.iter().filter(|b| b.kind == k).cloned().collect())).collect()
}

/// Whether a block matches what's typed (its name, kind, tags or variables).
fn matches(b: &Block, q: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.is_empty()
        || b.name.to_lowercase().contains(&q)
        || b.kind.contains(&q)
        || b.id.contains(&q)
        || b.tags.iter().any(|t| t.to_lowercase().contains(&q))
}

/// A block as a medium for the timeline's ghost while it's dragged (nothing read from disk).
pub(super) fn ghost_media(key: &str) -> Option<Media> {
    let b = super::compositions::block(key)?;
    let mut m = blank_media();
    m.name = b.name.clone();
    m.kind = MediaKind::Composition;
    m.path = b.folder.clone();
    m.duration_ms = ((b.duration_s * 1000.0).round() as u64).max(1000);
    m.width = b.size.0;
    m.height = b.size.1;
    Some(m)
}

fn blank_media() -> Media {
    Media {
        id: Id::new(),
        name: String::new(),
        kind: MediaKind::Composition,
        path: PathBuf::new(),
        duration_ms: 5000,
        width: 1920,
        height: 1080,
        audio: Vec::new(),
        studio_take: None,
        item: None,
        look: None,
        transcript: None,
        tracks: Vec::new(),
        zooms: None,
        screen: None,
        bin: None,
        tags: Vec::new(),
        composition: None,
        extra: Default::default(),
    }
}

/// Makes the posters that aren't in the cache yet (one thread, one after another): those there
/// are sent first, so the panel fills at once with what's known.
fn make_posters(blocks: Vec<Block>, tx: std::sync::mpsc::Sender<Done>) {
    let dir = lightair_platform::paths::data_dir().join("cache").join("blocks");
    let _ = std::fs::create_dir_all(&dir);
    let mut missing = Vec::new();
    for b in blocks {
        let hash = lightair_compose::composition::hash(&b.folder).unwrap_or_default();
        let path = dir.join(format!("{hash}.png"));
        let vars = super::compositions::media_of(&b.folder)
            .ok()
            .and_then(|m| m.composition.map(|c| c.variables.len()))
            .unwrap_or(0);
        if path.is_file() {
            let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Poster(b.folder.clone(), Some(path), vars)));
        } else {
            missing.push((b, path, vars));
        }
    }
    let Some(source) = super::compositions::source() else {
        for (b, _, vars) in missing {
            let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Poster(b.folder, None, vars)));
        }
        return;
    };
    for (b, path, vars) in missing {
        let made = (|| {
            let m = super::compositions::media_of(&b.folder).ok()?;
            let values = lightair_render::variables::composition_values(
                &m,
                &Clip::new(m.id, 0, m.duration_ms),
                &BTreeMap::new(),
            );
            let len = m.duration_ms as f64 / 1000.0;
            let t = if b.poster_s > 0.0 { b.poster_s } else { len / 3.0 };
            let size = (m.width, m.height);
            let px = source.frame(&lightair_render::FrameRequest {
                media: &m,
                values: &values,
                time_s: t,
                size,
                preview: false,
            })?;
            // premultiplied RGBA: back to plain colour for the file
            let mut rgba = px.to_vec();
            for p in rgba.as_chunks_mut::<4>().0 {
                let a = p[3] as u32;
                if a > 0 && a < 255 {
                    for c in &mut p[..3] {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            let img = image::RgbaImage::from_raw(size.0, size.1, rgba)?;
            let w = 480u32;
            let h = ((w as f32 * size.1 as f32 / size.0.max(1) as f32).round() as u32).max(1);
            let small = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
            small.save(&path).ok()?;
            Some(path)
        })();
        let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Poster(b.folder, made, vars)));
    }
}

impl EditSession {
    /// The Blocks panel, its search made (it needs the window) and its posters asked for.
    pub(super) fn blocks_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.comp.blocks.search.is_none() {
            let n = super::compositions::blocks().len();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(format!("Search {n} blocks")));
            let sub = cx.subscribe(&input, |this, _, _: &InputEvent, cx| {
                this.comp.blocks.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.comp.blocks.search = Some(input);
        }
        if !self.comp.blocks.making {
            self.comp.blocks.making = true;
            let (blocks, tx) = (super::compositions::blocks(), self.tx.clone());
            std::thread::Builder::new().name("block-posters".into()).spawn(move || make_posters(blocks, tx)).ok();
        }
        // Installed: looked for again when the workspace or the project's compositions change
        let comps =
            self.project.as_ref().map_or(0, |p| p.media.iter().filter(|m| m.kind == MediaKind::Composition).count());
        if let Some(ws) = self.workspace.clone()
            && self.comp.blocks.installed_for.as_ref() != Some(&(ws.clone(), comps))
        {
            self.comp.blocks.installed_for = Some((ws.clone(), comps));
            let tx = self.tx.clone();
            std::thread::Builder::new()
                .name("installed-compositions".into())
                .spawn(move || {
                    let found = super::compositions::installed(&ws);
                    let _ = tx.send(Done::Comp(super::comp_ui::CompDone::Installed(found.clone())));
                    make_posters(found, tx);
                })
                .ok();
        }
        self.blocks_panel(cx).into_any_element()
    }

    fn blocks_panel(&self, cx: &mut Context<Self>) -> Div {
        let st = &self.comp.blocks;
        let query = st.search.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let all = super::compositions::blocks();
        let kinds = by_kind(&all);
        let cols = if st.width.get() >= 420.0 { 3 } else { 2 };
        let mut body = div().flex().flex_col().gap_1();
        let mut shown = 0;
        // Installed last: the person's own compositions
        let mut kinds = kinds;
        if !st.installed.is_empty() {
            kinds.push(("installed".to_string(), st.installed.clone()));
        }
        for (kind, blocks) in &kinds {
            let mut grid = super::grids::cards(cols);
            let mut n = 0;
            for b in blocks.iter().filter(|b| matches(b, &query)) {
                grid = grid.child(self.block_card(b, cx));
                n += 1;
            }
            shown += n;
            // (each kind stays a child, empty when searched away, so the chips' scroll targets hold)
            let title = kind_title(kind);
            body = body.child(div().flex().flex_col().gap_2().when(n > 0, |d| {
                d.child(
                    div()
                        .pt_2()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tok::text())
                        .child(title)
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(tok::text_tertiary())
                                .child(n.to_string()),
                        ),
                )
                .child(grid)
            }));
        }
        let chips = query.trim().is_empty().then(|| {
            let mut row = div().id("ed-block-chips").flex().gap_1().overflow_x_scroll();
            for (n, (kind, _)) in kinds.iter().enumerate() {
                row = row.child(
                    div()
                        .id(("ed-block-chip", n))
                        .flex_none()
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(px(11.))
                        .border_1()
                        .border_color(tok::border())
                        .text_size(px(11.))
                        .text_color(tok::text_secondary())
                        .cursor_pointer()
                        .hover(|d| d.text_color(tok::text()).border_color(tok::border_strong()))
                        .child(kind_title(kind))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.comp.blocks.scroll.scroll_to_item(n);
                            cx.notify();
                        })),
                );
            }
            div().relative().child(row).child(div().absolute().top_0().bottom_0().right_0().w(px(24.)).bg(
                linear_gradient(
                    90.,
                    linear_color_stop(tok::bg_panel().opacity(0.0), 0.),
                    linear_color_stop(tok::bg_panel(), 1.),
                ),
            ))
        });
        let search = st.search.as_ref().map(|input| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().flex_1().child(TextInput::new(input).small().prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary())).cleanable(true)))
                .child(ui::info("ed-blocks-hint", "Click a block to add it at the playhead, or drag it onto a track. It's copied into the project: its folder is yours to edit."))
        });
        // the panel's width, measured as it's laid out: crossing 420 points draws it again with
        // the other number of columns
        let width = st.width.clone();
        let me = cx.entity().downgrade();
        let measure = canvas(
            move |b, _, cx| {
                let w = f32::from(b.size.width);
                if (width.replace(w) >= 420.0) != (w >= 420.0) {
                    let me = me.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .child(measure)
            .child(div().flex_none().flex().flex_col().gap_2().px_3().pt_2().pb_1().children(search).children(chips))
            .child(
                body.id("ed-blocks")
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_3()
                    .when(all.is_empty() && st.installed.is_empty(), |d| {
                        d.child(looks::line("No blocks here (this build doesn't include them)."))
                    })
                    .when(shown == 0 && !(all.is_empty() && st.installed.is_empty()), |d| {
                        d.child(looks::line(format!("No blocks match “{}”.", query.trim())))
                    })
                    .scroll_y_with("ed-blocks", &self.comp.blocks.scroll),
            )
    }

    /// A block's card: its poster (always on a dark well, as footage is), its name until the
    /// poster's made; its name, length and variables in the tooltip.
    fn block_card(&self, b: &Block, cx: &mut Context<Self>) -> Stateful<Div> {
        let poster = self.comp.blocks.posters.get(&b.folder).cloned().flatten();
        let vars = self.comp.blocks.variables.get(&b.folder).copied();
        let tip = match vars {
            Some(1) => {
                format!("{} · {} · 1 variable", b.name, super::comp_ui::short_len((b.duration_s * 1000.0) as u64))
            }
            Some(n) => {
                format!("{} · {} · {n} variables", b.name, super::comp_ui::short_len((b.duration_s * 1000.0) as u64))
            }
            None => format!("{} · {}", b.name, super::comp_ui::short_len((b.duration_s * 1000.0) as u64)),
        };
        let key = b.id.clone();
        let drag = DraggedMedia::new(
            b.name.clone(),
            MediaSource::Block(b.id.clone()),
            poster.clone(),
            "code",
            &self.drag_hidden,
        );
        let now = std::time::Instant::now();
        let id = ElementId::Name(SharedString::from(format!("ed-block-{}", b.id)));
        let _ = now;
        div()
            .id(id)
            .relative()
            .w_full()
            .min_w_0()
            .aspect_ratio(16.0 / 9.0)
            .rounded(px(6.))
            .overflow_hidden()
            .bg(linear_gradient(160., linear_color_stop(rgb(0x1A1B20), 0.), linear_color_stop(rgb(0x101012), 1.)))
            .border_1()
            .border_color(rgb(0x2A2A2D))
            .hover(|d| d.border_color(rgb(0x6E6E73)))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match poster {
                Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Contain)),
                None => d.child(
                    div().px_2().text_size(px(12.)).text_color(rgb(0xA1A1AA)).text_center().child(b.name.clone()),
                ),
            })
            .tooltip(ui::tip(tip))
            .on_click(cx.listener(move |this, _, _, cx| this.add_block(&key, None, None, cx)))
            .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
    }
}
