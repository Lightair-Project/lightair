//! Words and looks in the Editor (docs/plans/video-editor.md, phase 3): text and shapes from
//! the media panel, captions made from the project's sound, and the inspector's text, shape,
//! filter, transition and keyframe controls.

use super::*;
use lightair_render::sequence::{Clip, Content, Filter, Keyframe, ShapeKind, ShapeStyle, TextStyle, Transition, TransitionKind};

/// Colours offered for words and shapes.
const PALETTE: [u32; 9] = [0xFFFFFF, 0x111111, 0xFACC15, 0xF97316, 0xF43F5E, 0xA855F7, 0x3B82F6, 0x22C55E, 0x67E8F9];

/// Where the speech model is kept.
pub(super) fn model() -> PathBuf {
    lightair_render::speech::model_path(&lightair_platform::paths::data_dir())
}

/// Whether the speech model is there, for drawing (looked for off the window's thread; asked
/// again after a download).
pub(super) static MODEL_THERE: crate::slow::Slow<bool> =
    crate::slow::Slow::new(std::time::Duration::from_secs(10), |_| model().is_file());

/// The text styles offered (the Text panel's), sized for a sequence of `size`: (name, style,
/// where it goes).
pub(super) fn text_presets(size: (u32, u32)) -> Vec<(&'static str, TextStyle, Transform)> {
    super::text_styles::STYLES
        .iter()
        .map(|st| {
            let (style, at) = st.make(size);
            (st.name, style, at)
        })
        .collect()
}

/// The shapes offered, sized for a sequence of `size`.
pub(super) fn shape_presets(size: (u32, u32)) -> Vec<(&'static str, ShapeStyle)> {
    let k = size.1 as f32 / 1080.0;
    let s = |shape, w: f32, h: f32, fill: Option<(u32, f32)>, stroke: Option<(u32, f32)>, radius: f32| ShapeStyle {
        shape,
        width: w * k,
        height: h * k,
        fill,
        stroke: stroke.map(|(c, l)| (c, l * k)),
        radius: radius * k,
    };
    vec![
        ("Box", s(ShapeKind::Rectangle, 600.0, 340.0, Some((0xFFFFFF, 1.0)), None, 0.0)),
        ("Rounded", s(ShapeKind::Rectangle, 600.0, 340.0, Some((0x3B82F6, 0.9)), None, 40.0)),
        ("Circle", s(ShapeKind::Ellipse, 360.0, 360.0, Some((0xF43F5E, 1.0)), None, 0.0)),
        ("Frame", s(ShapeKind::Rectangle, 640.0, 360.0, None, Some((0xFACC15, 12.0)), 16.0)),
        ("Ring", s(ShapeKind::Ellipse, 360.0, 360.0, None, Some((0xFFFFFF, 14.0)), 0.0)),
        ("Arrow", s(ShapeKind::Arrow, 420.0, 160.0, Some((0xF43F5E, 1.0)), None, 0.0)),
    ]
}

/// What a made clip is called on the timeline.
pub(super) fn content_name(c: &Content) -> String {
    match c {
        Content::Text(t) => {
            let line = t.text.lines().next().unwrap_or("").trim();
            if line.is_empty() { "Text".into() } else { line.into() }
        }
        Content::Shape(s) => match s.shape {
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Arrow => "Arrow",
        }
        .into(),
    }
}

fn hex(c: u32) -> Rgba {
    rgb(c)
}

impl EditSession {
    // ------------------------------------------------------------ the media panel's tabs

    /// The Text panel: its search and kind chips, then each kind's styles as cards (a picture
    /// of the style, drawn by the renderer); a click adds one at the playhead, a drag puts it on
    /// a track.
    pub(super) fn text_panel(&mut self, cx: &mut Context<Self>) -> Div {
        use super::text_styles::{matches, KINDS, STYLES};
        if let Some(dir) = self.text_cards.want() {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Done::TextCards(super::text_styles::make_cards(&dir)));
            });
        }
        let query = self.text_search.as_ref().map(|i| i.read(cx).value().to_string()).unwrap_or_default();
        let size = self.seq().map_or((1920, 1080), |s| s.size);
        let cols: u16 = if self.text_width.get() < 250.0 { 2 } else { 3 };
        let mut body = div().flex().flex_col().gap_1();
        let mut shown = 0;
        for kind in KINDS {
            let mut grid = super::grids::cards(cols as usize);
            let mut n = 0;
            for (i, st) in STYLES.iter().enumerate().filter(|(_, st)| st.kind == kind && matches(st, &query)) {
                let (style, place) = st.make(size);
                let picture = self.text_cards.pictures.get(i).cloned().flatten();
                grid = grid.child(self.text_card(i, st.name, picture, style, place, cx));
                n += 1;
            }
            shown += n;
            // (each kind stays a child, empty when searched away, so the chips' scroll targets hold)
            body = body.child(div().flex().flex_col().gap_2().when(n > 0, |d| d.child(super::grids::section_head(kind, Some(n))).child(grid)));
        }
        let chips = query.is_empty().then(|| {
            let mut row = div().id("ed-text-chips").flex().gap_1().overflow_x_scroll();
            for (n, kind) in KINDS.into_iter().enumerate() {
                row = row.child(
                    div()
                        .id(("ed-text-chip", n))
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
                        .child(kind)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.text_scroll.scroll_to_item(n);
                            cx.notify();
                        })),
                );
            }
            div()
                .relative()
                .child(row)
                .child(div().absolute().top_0().bottom_0().right_0().w(px(24.)).bg(linear_gradient(90., linear_color_stop(tok::bg_panel().opacity(0.0), 0.), linear_color_stop(tok::bg_panel(), 1.))))
        });
        let search = self.text_search.as_ref().map(|input| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().flex_1().child(gpui_kit::component::input::Input::new(input).small().prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary())).cleanable(true)))
                .child(crate::ui::info("ed-text-hint", "Click a style to add it at the playhead, or drag it onto a track. Double-click text on the canvas to type its words."))
        });
        // the panel's width, measured as it's laid out: crossing 250 points draws it again with
        // the other number of columns
        let width = self.text_width.clone();
        let me = cx.entity().downgrade();
        let measure = canvas(
            move |b, _, cx| {
                let w = f32::from(b.size.width);
                if (width.replace(w) < 250.0) != (w < 250.0) {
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
                body.id("ed-text")
                    .flex_1()
                    .min_h_0()
                    .px_3()
                    .pb_3()
                    .when(shown == 0, |d| d.child(line(format!("No styles match “{query}”."))))
                    .scroll_y_with("ed-text", &self.text_scroll),
            )
    }

    /// A style's card: its picture (the words as the canvas draws them, on a dark well, whatever
    /// the theme, as footage is), its name in a tooltip.
    fn text_card(&self, i: usize, name: &'static str, picture: Option<PathBuf>, style: TextStyle, place: Transform, cx: &mut Context<Self>) -> Stateful<Div> {
        let words = SharedString::from(style.text.clone());
        let (colour, bold, boxed) = (style.color, style.bold, style.background);
        let source = MediaSource::Content(Content::Text(style), place);
        let drag = DraggedMedia::new(name, source.clone(), None, "type", &self.drag_hidden);
        div()
            .id(("ed-txt", i))
            .h(px(60.))
            .min_w_0()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(rgb(0x232325))
            .border_1()
            .border_color(rgb(0x2A2A2D))
            .hover(|d| d.border_color(rgb(0x6E6E73)))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .map(|d| match picture {
                Some(p) => d.child(img(p).size_full().object_fit(ObjectFit::Contain)),
                // (until its picture is made: the words in the interface's font)
                None => d.child(
                    div()
                        .px_1p5()
                        .rounded(px(3.))
                        .text_size(px(14.))
                        .truncate()
                        .when(bold, |d| d.font_weight(FontWeight::BOLD))
                        .text_color(hex(colour))
                        .when_some(boxed, |d, (c, a)| d.bg(Rgba { a, ..hex(c) }))
                        .child(words),
                ),
            })
            .tooltip(ui::tip(name))
            .on_click(cx.listener(move |this, _, _, cx| this.add(source.clone(), None, None, cx)))
            .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
    }

    pub(super) fn captions_tab(&self, cx: &mut Context<Self>) -> Div {
        let has = self.seq().is_some_and(|s| s.tracks.iter().any(|t| t.captions && !t.clips.is_empty()));
        let action = if self.captioning {
            Button::new("ed-cap").label("Listening…").small().outline().loading(true).into_any_element()
        } else if self.downloading {
            Button::new("ed-cap").label("Downloading the speech model…").small().outline().loading(true).into_any_element()
        } else if !MODEL_THERE.get() {
            Button::new("ed-cap")
                .label("Get speech model")
                .icon(ui::icon("download"))
                .small()
                .outline()
                .tooltip("142 MB, once: speech is recognised on this computer, never sent anywhere")
                .on_click(cx.listener(|this, _, _, cx| this.download_model(cx)))
                .into_any_element()
        } else {
            Button::new("ed-cap")
                .label(if has { "Make captions again" } else { "Make captions" })
                .icon(ui::icon("captions"))
                .small()
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.make_captions(cx)))
                .into_any_element()
        };
        let styles: [(&'static str, i32); 3] = [("Boxed", 0), ("Outlined", 1), ("Yellow", 2)];
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading_hint("CAPTIONS", "The words heard in the project's sound become text clips on a captions track. Speech is recognised on this computer."))
            .child(div().flex().child(action))
            .when(has, |d| {
                d.child(heading_hint("STYLE", "Select a caption to change its words, or its look for all of them.")).child(self.chips("ed-capstyle", &styles, -1, |this, v, cx| {
                    this.restyle_captions(
                        move |t| match v {
                            0 => {
                                t.color = 0xFFFFFF;
                                t.background = Some((0x000000, 0.6));
                                t.outline = None;
                            }
                            1 => {
                                t.color = 0xFFFFFF;
                                t.background = None;
                                t.outline = Some(0x000000);
                            }
                            _ => {
                                t.color = 0xFACC15;
                                t.background = None;
                                t.outline = Some(0x000000);
                            }
                        },
                        cx,
                    )
                }, cx))
                .child(self.highlight_section(cx))
            })
    }

    /// Captions › Highlight spoken word (docs/plans/word-captions.md).
    fn highlight_section(&self, cx: &mut Context<Self>) -> Div {
        use lightair_render::highlight::WordHighlight;
        let first = self.seq().and_then(|s| s.tracks.iter().find(|t| t.captions)).and_then(|t| t.clips.first());
        let hl = first.map(|c| c.highlight).unwrap_or_default();
        let timed = first.is_some_and(|c| !c.words.is_empty());
        let head = heading_hint("HIGHLIGHT SPOKEN WORD", "Each caption lights the word being said, from the transcript's own timing. Colour and box can go together.");
        if !timed {
            return div().flex().flex_col().gap_2().child(head).child(line("Make captions again to highlight words"));
        }
        #[derive(Clone, Copy, PartialEq)]
        enum Card {
            None,
            Colour,
            Box,
            Scale,
        }
        let cards = [(Card::None, "None"), (Card::Colour, "Colour"), (Card::Box, "Box"), (Card::Scale, "Scale")];
        let on = |c: Card| match c {
            Card::None => !hl.on(),
            Card::Colour => hl.colour.is_some(),
            Card::Box => hl.box_colour.is_some(),
            Card::Scale => hl.scale.is_some(),
        };
        let mut moving = false;
        let mut grid = div().flex().flex_wrap().gap_2();
        for (n, (card, name)) in cards.into_iter().enumerate() {
            let selected = on(card);
            let (ring_colour, m) = super::backgrounds::ring(&ElementId::from(("ed-hl-ring", n)), selected);
            moving |= m;
            // the style drawn with its second word active
            let word = |t: &'static str, active: bool| {
                let d = div().px(px(3.)).rounded(px(3.)).child(t);
                match (card, active) {
                    (Card::Colour, true) => d.text_color(hex(0xFACC15)),
                    (Card::Box, true) => d.bg(hex(0xFACC15)).text_color(hex(0x000000)),
                    (Card::Scale, true) => d.text_size(px(15.)).font_weight(FontWeight::BOLD),
                    _ => d,
                }
            };
            grid = grid.child(
                div()
                    .id(("ed-hl-card", n))
                    .w(px(120.))
                    .flex_none()
                    .rounded(px(8.))
                    .border_2()
                    .border_color(ring_colour)
                    .p(px(2.))
                    .cursor_pointer()
                    .child(
                        div()
                            .h(px(44.))
                            .rounded(px(6.))
                            .bg(hex(0x1B1D22))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(1.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xFFFFFF))
                            .child(word("so", false))
                            .child(word("far", true))
                            .child(word("here", false)),
                    )
                    .child(div().pt_1().text_size(px(11.5)).text_color(if selected { tok::text() } else { tok::text_secondary() }).child(name))
                    .child(ui::motion::ticking(moving))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_highlight(
                            move |h: &mut WordHighlight| match card {
                                Card::None => {
                                    h.colour = None;
                                    h.box_colour = None;
                                    h.scale = None;
                                }
                                Card::Colour => {
                                    h.scale = None;
                                    h.colour = if h.colour.is_some() && h.box_colour.is_some() { None } else { Some(h.colour.unwrap_or(0xFACC15)) };
                                }
                                Card::Box => {
                                    h.scale = None;
                                    let alone = h.colour.is_none();
                                    h.box_colour = if h.box_colour.is_some() && h.colour.is_some() { None } else { Some(h.box_colour.unwrap_or(if alone { 0xFACC15 } else { 0x000000 })) };
                                }
                                Card::Scale => {
                                    h.colour = None;
                                    h.box_colour = None;
                                    h.scale = Some(h.scale.unwrap_or(1.15));
                                }
                            },
                            cx,
                        )
                    })),
            );
        }
        let colours = |id: &'static str, list: &'static [u32], current: Option<u32>, set: fn(&mut WordHighlight, u32), cx: &mut Context<Self>| {
            let mut row = div().flex().flex_wrap().gap_1p5();
            for (n, c) in list.iter().copied().enumerate() {
                row = row.child(
                    div()
                        .id((id, n))
                        .size(px(22.))
                        .rounded(px(5.))
                        .border_2()
                        .border_color(if current == Some(c) { tok::accent_primary() } else { tok::border() })
                        .bg(hex(c))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_highlight(move |h| set(h, c), cx))),
                );
            }
            row
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(head)
            .child(grid)
            .when_some(hl.colour, |d, c| {
                d.child(line("Word colour")).child(colours("ed-hl-col", &[0xFFFFFF, 0xFACC15, 0x22C55E, 0x3B82F6, 0xF43F5E], Some(c), |h, c| h.colour = Some(c), cx))
            })
            .when_some(hl.box_colour, |d, c| {
                d.child(line("Box colour")).child(colours("ed-hl-box", &[0xFACC15, 0xFFFFFF, 0x000000, 0xF43F5E], Some(c), |h, c| h.box_colour = Some(c), cx))
            })
            .when_some(hl.scale, |d, sc| {
                d.child(with_hint(div(), "How much bigger the spoken word grows. 100% keeps it the same size.").child(div().flex_1().child(self.stepper(
                    "ed-hl-scale",
                    "Scale",
                    sc * 100.0,
                    "%",
                    0.5,
                    1.0,
                    |this, v, cx| this.set_highlight(move |h| h.scale = Some((v / 100.0).clamp(1.0, 1.5)), cx),
                    cx,
                ))))
            })
            .when(hl.on(), |d| {
                d.child(with_hint(div(), "Highlights the word a moment before it is heard, so it reads as it's said. Words come from the transcript's own timing.").child(div().flex_1().child(self.stepper(
                    "ed-hl-lead",
                    "Look ahead",
                    hl.lead_ms as f32,
                    " ms",
                    1.0,
                    1.0,
                    |this, v, cx| this.set_highlight(move |h| h.lead_ms = v.clamp(0.0, 200.0) as u32, cx),
                    cx,
                ))))
            })
    }

    // ------------------------------------------------------------ captions

    pub(super) fn download_model(&mut self, cx: &mut Context<Self>) {
        if self.downloading {
            return;
        }
        let (path, tx) = (model(), self.tx.clone());
        self.downloading = true;
        self.note = Some("Downloading the speech model (142 MB)…".into());
        std::thread::spawn(move || {
            let r = (|| {
                std::fs::create_dir_all(path.parent().ok_or("no folder")?).map_err(|e| e.to_string())?;
                let part = path.with_extension("part");
                let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
                let ok = std::process::Command::new(curl)
                    .args(["-fsSL", "-o"])
                    .arg(&part)
                    .arg(lightair_render::speech::MODEL_URL)
                    .status()
                    .map_err(|e| e.to_string())?
                    .success();
                if !ok {
                    let _ = std::fs::remove_file(&part);
                    return Err("couldn't reach the download".to_string());
                }
                std::fs::rename(&part, &path).map_err(|e| e.to_string())
            })();
            let _ = tx.send(Done::Downloaded(r));
        });
        cx.notify();
    }

    /// Listens to the project's sound (on a thread) and makes its captions.
    pub(super) fn make_captions(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.owned() else { return };
        if self.captioning {
            return;
        }
        self.captioning = true;
        self.note = Some("Listening to the project…".into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = (|| {
                let dir = std::env::temp_dir().join(format!("lightair-captions-{}", std::process::id()));
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let wav = dir.join("sound.wav");
                let heard = lightair_render::seqrender::sound_to(o.view(), &wav).map_err(|e| e.to_string());
                let words = match heard {
                    Ok(true) => lightair_render::speech::transcribe(std::slice::from_ref(&wav), &model()).map_err(|e| e.to_string()),
                    Ok(false) => Err("the project has no sound to listen to".to_string()),
                    Err(e) => Err(e),
                };
                let _ = std::fs::remove_dir_all(&dir);
                Ok(lightair_render::speech::caption_lines_timed(&words?, 42))
            })();
            let _ = tx.send(Done::Captions(r));
        });
        cx.notify();
    }

    /// The captions heard with their words' timings (the highlight they had is kept).
    pub(super) fn take_captions_timed(&mut self, r: Result<Vec<(u64, u64, String, Vec<(u64, u64)>)>, String>, cx: &mut Context<Self>) {
        self.captioning = false;
        match r {
            Ok(lines) if lines.is_empty() => self.note = Some("No words were heard.".into()),
            Ok(lines) => {
                let n = lines.len();
                self.change(
                    |s| {
                        let first = s.tracks.iter().find(|t| t.captions).and_then(|t| t.clips.first());
                        let highlight = first.map(|c| c.highlight).unwrap_or_default();
                        let had = first.and_then(|c| match &c.content {
                            Some(Content::Text(t)) => Some((t.clone(), c.transform)),
                            _ => None,
                        });
                        let (style, place) = had.unwrap_or_else(|| s.caption_style());
                        s.set_captions_timed(&lines, &style, place, highlight);
                    },
                    cx,
                );
                self.note = Some(format!("{n} captions made").into());
            }
            Err(e) => self.note = Some(format!("Captions couldn't be made: {e}").into()),
        }
        cx.notify();
    }

    /// File › Import Captions…: an SRT or WebVTT file's cues become caption clips, as the API's
    /// `editor.captions.add` makes them.
    pub(super) fn import_captions_dialog(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| this.take_captions_timed(read_caption_file(&path), cx));
        })
        .detach();
    }

    /// Changes how the spoken word of every caption is drawn.
    pub(super) fn set_highlight(&mut self, f: impl Fn(&mut lightair_render::highlight::WordHighlight), cx: &mut Context<Self>) {
        self.change(
            |s| {
                for t in s.tracks.iter_mut().filter(|t| t.captions) {
                    for c in &mut t.clips {
                        f(&mut c.highlight);
                    }
                }
            },
            cx,
        );
    }

    /// Changes the look of every caption.
    pub(super) fn restyle_captions(&mut self, f: impl Fn(&mut TextStyle), cx: &mut Context<Self>) {
        self.change(
            |s| {
                for t in s.tracks.iter_mut().filter(|t| t.captions) {
                    for c in &mut t.clips {
                        if let Some(Content::Text(style)) = &mut c.content {
                            f(style);
                        }
                    }
                }
            },
            cx,
        );
    }

    // ------------------------------------------------------------ the selected text's words

    /// Keeps the text box in step with the selected text clip (made when one is selected).
    pub(super) fn sync_text_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = self.selected.and_then(|id| self.seq()?.clip(id)).and_then(|c| match &c.content {
            Some(Content::Text(t)) => Some((c.id, t.text.clone())),
            _ => None,
        });
        let Some((id, text)) = want else {
            self.text_edit = None;
            return;
        };
        if let Some((cur, input)) = &self.text_edit
            && *cur == id
        {
            // changed elsewhere (undo): shown, unless it's being typed
            if self.text_before.is_none() && input.read(cx).value() != text {
                input.update(cx, |s, cx| s.set_value(text, window, cx));
            }
            return;
        }
        self.text_before = None;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Words"));
        input.update(cx, |s, cx| s.set_value(text, window, cx));
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                let value = input.read(cx).value().to_string();
                let same = this.seq().is_none_or(|s| s.clip(id).is_none_or(|c| matches!(&c.content, Some(Content::Text(t)) if t.text == value)));
                if same {
                    return;
                }
                // typing is one undo step, kept until the box is left
                if this.text_before.is_none() {
                    this.text_before = this.version();
                }
                if let Some(Content::Text(t)) = this.sequence_mut().and_then(|s| s.clip_mut(id)).and_then(|c| c.content.as_mut()) {
                    t.text = value;
                }
                this.settle(cx);
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.text_typed(),
            _ => {}
        });
        self._subscriptions.push(sub);
        self.text_edit = Some((id, input));
    }

    /// Typing ended: what it changed is one undo step.
    pub(super) fn text_typed(&mut self) {
        if let Some(before) = self.text_before.take()
            && self.version().as_ref() != Some(&before)
        {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    // ------------------------------------------------------------ the inspector

    /// Changes the selected made picture's content.
    fn set_content(&mut self, clip: Id, f: impl FnOnce(&mut Content), cx: &mut Context<Self>) {
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip).and_then(|c| c.content.as_mut()) {
                    f(c);
                }
            },
            cx,
        );
    }

    pub(super) fn swatches(&self, id: &'static str, current: Option<u32>, none: bool, on: impl Fn(&mut Self, Option<u32>, &mut Context<Self>) + Copy + 'static, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().flex_wrap().gap_1p5();
        let mut options: Vec<Option<u32>> = PALETTE.iter().map(|c| Some(*c)).collect();
        if none {
            options.insert(0, None);
        }
        for (n, c) in options.into_iter().enumerate() {
            let sel = c == current;
            row = row.child(
                div()
                    .id((id, n))
                    .size(px(22.))
                    .rounded(px(5.))
                    .border_2()
                    .border_color(if sel { tok::accent_primary() } else { tok::border() })
                    .cursor_pointer()
                    .map(|d| match c {
                        Some(c) => d.bg(hex(c)),
                        None => d.flex().items_center().justify_center().child(ui::icon("x").size(px(12.)).text_color(tok::text_tertiary())),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| on(this, c, cx))),
            );
        }
        row
    }

    /// The text or shape tab of a made picture.
    pub(super) fn content_section(&self, c: &Clip, mut body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let k = self.seq().map_or(1.0, |s| s.size.1 as f32 / 1080.0);
        let on_captions = self.seq().and_then(|s| s.find(cid)).is_some_and(|(t, _)| self.seq().is_some_and(|s| s.tracks[t].captions));
        match &c.content {
            Some(Content::Text(t)) => {
                // a caption's look goes to all of them
                let set = move |this: &mut Self, f: &dyn Fn(&mut TextStyle), cx: &mut Context<Self>| {
                    if on_captions {
                        this.restyle_captions(f, cx);
                    } else {
                        this.set_content(cid, |c| if let Content::Text(t) = c { f(t) }, cx);
                    }
                };
                if let Some((_, input)) = self.text_edit.as_ref().filter(|(id, _)| *id == cid) {
                    body = body.child(label("WORDS")).child(TextInput::new(input).small());
                }
                body = self.font_section(cid, t, body, cx);
                body = body
                    .child(label("LOOK").when(on_captions, |d| with_hint(d, "A caption: its look changes every caption.")))
                    .child(self.stepper("ed-tsize", "Size", t.size / k, "", 0.7, 1.0, move |this, v, cx| set(this, &|t| t.size = (v * k).clamp(8.0 * k, 400.0 * k), cx), cx))
                    .child(self.stepper("ed-twidth", "Line width", t.width / self.seq().map_or(1920.0, |s| s.size.0 as f32) * 100.0, "%", 0.8, 1.0, move |this, v, cx| {
                        let w = this.seq().map_or(1920.0, |s| s.size.0 as f32);
                        set(this, &|t| t.width = (v / 100.0 * w).clamp(w * 0.1, w), cx)
                    }, cx))
                    .child(self.swatches("ed-tcol", Some(t.color), false, move |this, c, cx| set(this, &|t| t.color = c.unwrap_or(0xFFFFFF), cx), cx))
                    .child(self.chips("ed-talign", &[("Left", 0u8), ("Centre", 1), ("Right", 2)], t.align, move |this, v, cx| set(this, &|t| t.align = v, cx), cx))
                    .child(label("BOX BEHIND"))
                    .child(self.swatches("ed-tbg", t.background.map(|b| b.0), true, move |this, c, cx| set(this, &|t| t.background = c.map(|c| (c, t.background.map_or(0.75, |b| b.1))), cx), cx))
                    .child(label("OUTLINE"))
                    .child(self.swatches("ed-tline", t.outline, true, move |this, c, cx| set(this, &|t| t.outline = c, cx), cx));
            }
            Some(Content::Shape(s)) => {
                let set = move |this: &mut Self, f: &dyn Fn(&mut ShapeStyle), cx: &mut Context<Self>| this.set_content(cid, |c| if let Content::Shape(s) = c { f(s) }, cx);
                body = body
                    .child(label("SHAPE"))
                    .child(self.chips("ed-skind", &[("Rectangle", ShapeKind::Rectangle), ("Ellipse", ShapeKind::Ellipse), ("Arrow", ShapeKind::Arrow)], s.shape, move |this, v, cx| set(this, &|s| s.shape = v, cx), cx))
                    .child(self.stepper("ed-sw", "Width", s.width / k, "", 3.0, 1.0, move |this, v, cx| set(this, &|s| s.width = (v * k).max(8.0), cx), cx))
                    .child(self.stepper("ed-sh", "Height", s.height / k, "", 3.0, 1.0, move |this, v, cx| set(this, &|s| s.height = (v * k).max(8.0), cx), cx))
                    .when(s.shape == ShapeKind::Rectangle, |d| d.child(self.stepper("ed-sr", "Corners", s.radius / k, "", 1.3, 1.0, move |this, v, cx| set(this, &|s| s.radius = (v * k).clamp(0.0, s.width.min(s.height) / 2.0), cx), cx)))
                    .child(label("FILL"))
                    .child(self.swatches("ed-sfill", s.fill.map(|f| f.0), true, move |this, c, cx| set(this, &|s| s.fill = c.map(|c| (c, s.fill.map_or(1.0, |f| f.1))), cx), cx))
                    .child(label("LINE"))
                    .child(self.swatches("ed-sline", s.stroke.map(|f| f.0), true, move |this, c, cx| set(this, &|s| s.stroke = c.map(|c| (c, s.stroke.map_or(10.0 * k, |f| f.1))), cx), cx))
                    .when(s.stroke.is_some(), |d| {
                        d.child(self.stepper("ed-slw", "Line width", s.stroke.map_or(0.0, |f| f.1) / k, "", 0.3, 1.0, move |this, v, cx| {
                            set(this, &|s| {
                                if let Some(f) = &mut s.stroke {
                                    f.1 = (v * k).clamp(k, 80.0 * k);
                                }
                            }, cx)
                        }, cx))
                    });
            }
            None => {}
        }
        body
    }

    /// Position, scale, rotation and opacity at the playhead, and the clip's keyframes.
    pub(super) fn transform_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        use std::rc::Rc;
        let cid = c.id;
        let inside = c.start_ms <= self.playhead && self.playhead < c.end_ms();
        // the picture's place, and its tilt in 3D (with perspective)
        const KEYS: [&str; 7] = ["x", "y", "scale", "rotation", "opacity", "tilt.x", "tilt.y"];
        let tip = if inside {
            "◇ keys a value at the playhead; with keys, a change sets the one there. The ◇ by the title keys them all."
        } else {
            "Move the playhead over the clip to key its values."
        };
        body.child(self.keyed_title_hint(c, "TRANSFORM", &KEYS, Some(tip), cx))
            .child(self.keyed(c, "scale", "Scale", Rc::new(|v| format!("{:.0}%", v * 100.0)), 0.05, (0.05, 10.0), cx))
            .child(self.keyed(c, "x", "Position X", Rc::new(|v| format!("{v:.0}")), 10.0, (-20_000.0, 20_000.0), cx))
            .child(self.keyed(c, "y", "Position Y", Rc::new(|v| format!("{v:.0}")), 10.0, (-20_000.0, 20_000.0), cx))
            .child(self.keyed(c, "rotation", "Rotate", Rc::new(|v| format!("{v:.0}°")), 5.0, (-3_600.0, 3_600.0), cx))
            .child(self.keyed(c, "opacity", "Opacity", Rc::new(|v| format!("{:.0}%", v * 100.0)), 0.1, (0.0, 1.0), cx))
            .child(self.keyed(c, "tilt.x", "Tilt", Rc::new(|v| format!("{v:.0}°")), 2.0, (-89.0, 89.0), cx))
            .child(self.keyed(c, "tilt.y", "Swivel", Rc::new(|v| format!("{v:.0}°")), 2.0, (-89.0, 89.0), cx))
            .child(Button::new("ed-reset").label("Reset").icon(ui::icon("rotate-ccw")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                this.change(
                    |s| {
                        if let Some(c) = s.clip_mut(cid) {
                            c.transform = Transform::default();
                            c.tilt = (0.0, 0.0);
                            c.keyframes.clear();
                            for p in KEYS {
                                c.anim.remove(p);
                            }
                        }
                    },
                    cx,
                )
            })))
            .map(|b| self.fades_section(c, b, cx))
    }


    pub(super) fn filter_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let f = c.filter;
        // the filter is chosen in the media panel's Filters; here, how it's set
        let name = match Filter::PRESETS.iter().find(|p| p.1 == f) {
            Some((n, _)) => (*n).to_string(),
            None => "Custom".to_string(),
        };
        use std::rc::Rc;
        body.child(label_hint("FILTER", "Choose one in the Filters tab on the left."))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_size(px(12.)).child(name))
                    .when(!f.is_none(), |d| {
                        d.child(Button::new("ed-fclear").label("Reset").xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                            this.change(
                                |s| {
                                    if let Some(c) = s.clip_mut(cid) {
                                        c.filter = Filter::default();
                                        for p in lightair_render::keys::FILTER {
                                            c.anim.remove(p);
                                        }
                                    }
                                },
                                cx,
                            )
                        })))
                    }),
            )
            .child(self.keyed_title(c, "ADJUST", &lightair_render::keys::FILTER, cx))
            .child(self.keyed(c, "brightness", "Brightness", Rc::new(|v| format!("{:+.0}", v * 100.0)), 0.05, (-1.0, 1.0), cx))
            .child(self.keyed(c, "contrast", "Contrast", Rc::new(|v| format!("{:+.0}", (v - 1.0) * 100.0)), 0.05, (0.0, 2.0), cx))
            .child(self.keyed(c, "saturation", "Saturation", Rc::new(|v| format!("{:+.0}", (v - 1.0) * 100.0)), 0.1, (0.0, 2.0), cx))
            .child(self.keyed(c, "temperature", "Warmth", Rc::new(|v| format!("{:+.0}", v * 100.0)), 0.1, (-1.0, 1.0), cx))
            .child(self.keyed(c, "vignette", "Vignette", Rc::new(|v| format!("{:.0}", v * 100.0)), 0.1, (0.0, 1.0), cx))
            .child(self.keyed(c, "blur", "Blur", Rc::new(|v| format!("{:.0}", v * 100.0)), 0.1, (0.0, 1.0), cx))
    }

    pub(super) fn transition_section(&self, c: &Clip, body: Div, cx: &mut Context<Self>) -> Div {
        let cid = c.id;
        let before = self.seq().and_then(|s| s.before(cid)).cloned();
        let Some(prev) = before else {
            return body.child(label("TRANSITION")).child(line("A transition plays across a cut: put this clip right after another on its track."));
        };
        let longest = (prev.len_ms().min(c.len_ms())).max(100);
        let kind = c.transition.map(|t| t.kind);
        let dur = c.transition.map_or(500, |t| t.duration_ms);
        let set = move |this: &mut Self, kind: Option<TransitionKind>, dur: u64, cx: &mut Context<Self>| {
            this.change(|s| if let Some(c) = s.clip_mut(cid) { c.transition = kind.map(|kind| Transition { kind, duration_ms: dur.min(longest) }) }, cx)
        };
        body.child(label_hint("TRANSITION FROM THE CLIP BEFORE", "Choose one in the Transitions tab on the left."))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_size(px(12.)).child(kind.map_or("None", TransitionKind::name)))
                    .when(kind.is_some(), |d| d.child(Button::new("ed-tnone").label("Remove").icon(ui::icon("x")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| set(this, None, dur, cx))))),
            )
            .when(kind.is_some(), |d| {
                d.child(label("LENGTH")).child(self.chips(
                    "ed-td",
                    &[("0.3 s", 300u64), ("0.5 s", 500), ("1 s", 1_000), ("1.5 s", 1_500), ("2 s", 2_000)],
                    dur,
                    move |this, v, cx| set(this, kind, v, cx),
                    cx,
                ))
            })
            .when(kind.is_some(), |d| {
                d.child(Button::new("ed-tall").label("Use at every cut").icon(ui::icon("blend")).xsmall().ghost().on_click(cx.listener(move |this, _, _, cx| {
                    this.change(
                        |s| {
                            let cuts: Vec<Id> = s.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.captions).flat_map(|t| t.clips.iter().map(|c| c.id)).filter(|c| s.before(*c).is_some()).collect();
                            for id in cuts {
                                let len = s.before(id).map_or(0, Clip::len_ms).min(s.clip(id).map_or(0, Clip::len_ms)).max(100);
                                if let Some(c) = s.clip_mut(id) {
                                    c.transition = kind.map(|kind| Transition { kind, duration_ms: dur.min(len) });
                                }
                            }
                        },
                        cx,
                    )
                })))
            })
    }
}

pub(super) fn heading(t: &'static str) -> Div {
    div().pt_2().pb_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child(t)
}

/// A section's title: a line above it, its name in sentence case.
pub(super) fn label(t: &'static str) -> Div {
    let mut name = t.to_lowercase();
    if let Some(first) = name.get(0..1) {
        name = first.to_uppercase() + &name[1..];
    }
    div().mt_2().pt_3().border_t_1().border_color(tok::border()).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text()).child(name)
}

/// `title` (a heading, a label, a row) with an ⓘ right after its text: how it works, on hover
/// (docs/ui-sweep.md: on screen, a control shows its label and value; explanations go in a
/// tooltip, beside what they explain).
pub(super) fn with_hint(title: Div, t: impl Into<SharedString>) -> Div {
    let t: SharedString = t.into();
    title.flex().items_center().gap_1().child(crate::ui::info(SharedString::from(format!("hint-{t}")), t))
}

/// A small heading with its ⓘ.
pub(super) fn heading_hint(t: &'static str, tip: impl Into<SharedString>) -> Div {
    with_hint(heading(t), tip)
}

/// A section's title with its ⓘ.
pub(super) fn label_hint(t: &'static str, tip: impl Into<SharedString>) -> Div {
    with_hint(label(t), tip)
}

/// A value or a state to act on, shown: one short line ("1920×1080 · 16:9", "2 hidden").
pub(super) fn line(t: impl Into<SharedString>) -> Div {
    div().text_size(px(11.5)).line_height(px(16.)).text_color(tok::text_tertiary()).child(t.into())
}

impl EditSession {
    /// For the screenshot hooks: a title (moving), a shape, a filter and a crossfade on the open
    /// project; `second` shows the second clip's transition and the captions tab instead.
    pub fn hook_looks(&mut self, second: bool, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let size = seq.size;
        let videos: Vec<Id> = seq.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| t.clips.iter().map(|c| c.id)).collect();
        let (_, mut title, place) = text_presets(size).swap_remove(0);
        title.text = "Lightair".into();
        let (_, shape) = shape_presets(size).swap_remove(1);
        let mut made = None;
        self.change(
            |s| {
                let t = s.place_content(Content::Text(title), 1_000, 6_000);
                if let Some(c) = s.clip_mut(t) {
                    c.transform = place;
                    c.keyframes = vec![
                        Keyframe { at_ms: 0, transform: Transform { y: -200.0, opacity: 0.0, ..place } },
                        Keyframe { at_ms: 1_000, transform: place },
                    ];
                }
                let sh = s.place_content(Content::Shape(shape), 1_000, 6_000);
                if let Some(c) = s.clip_mut(sh) {
                    c.transform = Transform { x: 0.0, y: 330.0, scale: 0.5, opacity: 0.8, ..Transform::default() };
                }
                if let Some(first) = videos.first().and_then(|id| s.clip_mut(*id)) {
                    first.filter = Filter::PRESETS[2].1;
                }
                if let Some(c) = videos.get(1).and_then(|id| s.clip_mut(*id)) {
                    c.transition = Some(Transition { kind: TransitionKind::Crossfade, duration_ms: 1_000 });
                }
                made = Some(t);
            },
            cx,
        );
        if second {
            self.pick_only(videos.get(1).copied());
            self.tab = InspectorTab::Transition;
            self.seek(11_800, cx);
        } else {
            self.pick_only(made);
            self.tab = InspectorTab::Text;
            self.seek(2_500, cx);
        }
    }
}

/// The cues of an SRT or WebVTT file: (start ms, end ms, text, no word timings). The timing line
/// `start --> end` (`,` or `.` before the milliseconds, `mm:ss.mmm` allowed) opens each cue, its
/// text is the lines under it with basic tags (`<i>`, `<v Name>`) and the common entities taken
/// out; WEBVTT headers, NOTE, STYLE and REGION blocks are skipped.
pub(super) fn read_caption_file(path: &std::path::Path) -> Result<Vec<(u64, u64, String, Vec<(u64, u64)>)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_caption_cues(&text)
}

fn parse_caption_cues(text: &str) -> Result<Vec<(u64, u64, String, Vec<(u64, u64)>)>, String> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut cues = Vec::new();
    for block in text.split("\n\n") {
        let lines: Vec<&str> = block.lines().collect();
        let Some(at) = lines.iter().position(|l| l.contains("-->")) else { continue };
        // a header, note, style or region block never has a timing line of its own
        let Some((a, b)) = lines[at].split_once("-->") else { continue };
        let (Some(start), Some(end)) = (caption_time(a), caption_time(b.split_whitespace().next().unwrap_or("")))
        else {
            continue;
        };
        let words = lines[at + 1..].iter().map(|l| caption_text(l)).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        if words.is_empty() || end <= start {
            continue;
        }
        cues.push((start, end, words, Vec::new()));
    }
    if cues.is_empty() {
        return Err("no caption cues in the file (SRT or WebVTT timings like 00:00:01,000 --> 00:00:03,500)".into());
    }
    Ok(cues)
}

/// `hh:mm:ss,mmm`, `hh:mm:ss.mmm`, or `mm:ss.mmm`, in milliseconds.
fn caption_time(t: &str) -> Option<u64> {
    let t = t.trim();
    let (clock, frac) = match t.rfind([',', '.']) {
        Some(i) => (&t[..i], &t[i + 1..]),
        None => (t, "0"),
    };
    let mut ms = 0u64;
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    for p in &parts {
        ms = ms * 60 + p.parse::<u64>().ok()?;
    }
    // the fraction is read as thousandths: "5" is 500 ms, "500" is 500 ms
    let digits: String = frac.chars().take(3).collect();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let frac: u64 = format!("{digits:0<3}").parse().ok()?;
    Some(ms * 1000 + frac)
}

/// A cue's line as shown: the tags taken out, the entities read, the spaces tidied.
fn caption_text(line: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in line.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out.replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", " ").replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
