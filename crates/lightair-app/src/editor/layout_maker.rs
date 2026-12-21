//! The Layout maker (docs/plans/camera-layouts-track.md, multi-camera; the design's "Layout
//! maker"): a layout of your own, made by placing slots for the screen, the cameras (A, B…), the
//! speaker (whoever Follow the speaker picks) and pictures on the frame. Drag a slot to move it,
//! its corners to size it: it snaps to the frame's edges and centre and to the other slots (red
//! guides; ⌥ drags without). Each slot has its shape, border, shadow and fit; the frame's shape
//! (16:9, 9:16, 1:1) keeps its own set of places, made from the first when first shown. Saved by
//! name in the project, and with "All projects" in Lightair's own layouts too (copied into a
//! project when one of its stretches uses it).

use std::cell::Cell;
use std::rc::Rc;

use super::layouts::{cam_colour, cam_dot};
use super::looks::label;
use super::*;
use gpui_kit::component::input::{Input, InputState};
use lightair_render::edit::{CamLayout, CustomLayout, CustomSlot, LayoutKind, SlotShape, SlotShows, camera_letter};

const RATIOS: [(&str, f32); 3] = [("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0), ("1:1", 1.0)];
/// The stage's largest size (points).
const STAGE: (f32, f32) = (560.0, 340.0);
/// How near an edge snaps (points).
const SNAP: f32 = 6.0;
/// A corner's grab (points).
const GRAB: f32 = 10.0;

/// A slot being moved or sized: which, which corner (right?, bottom?) or none (moved), where the
/// pointer began (window points), the stage's size then, and the slot's box then.
#[derive(Clone, Copy)]
struct MakerDrag {
    slot: usize,
    corner: Option<(bool, bool)>,
    from: (f32, f32),
    size: (f32, f32),
    was: (f32, f32, f32, f32),
}

pub(super) struct Maker {
    id: lightair_model::Id,
    name: Option<Entity<InputState>>,
    start_name: String,
    ratio: usize,
    slots: [Vec<CustomSlot>; 3],
    laid: [bool; 3],
    picked: Option<usize>,
    all: bool,
    drag: Option<MakerDrag>,
    /// The red guides shown while snapping (fractions of the frame).
    guides: (Option<f32>, Option<f32>),
    stage: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The stretch set to it once saved.
    stretch: Option<usize>,
}

/// Where layouts kept for every project are (Lightair's own data).
fn kept_path() -> std::path::PathBuf {
    lightair_platform::paths::data_dir().join("layouts.json")
}

/// The layouts kept for every project.
pub(super) fn kept() -> Vec<CustomLayout> {
    std::fs::read(kept_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep(c: &CustomLayout) {
    let mut all = kept();
    match all.iter_mut().find(|o| o.id == c.id) {
        Some(o) => *o = c.clone(),
        None => all.push(c.clone()),
    }
    if let Ok(b) = serde_json::to_vec_pretty(&all) {
        let _ = std::fs::create_dir_all(lightair_platform::paths::data_dir());
        let _ = std::fs::write(kept_path(), b);
    }
}

fn slot(shows: SlotShows, rect: (f32, f32, f32, f32), shape: SlotShape) -> CustomSlot {
    CustomSlot { shows, rect, shape, border: None, shadow: 0, fit: false }
}

impl EditSession {
    /// The Layout maker opened from stretch `index`: a copy of its layout (one of your own, or a
    /// built-in one as slots), to make into a new one.
    pub(super) fn open_layout_maker_from(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(seq) = self.seq() else { return };
        let l = seq.layouts.get(index).cloned().unwrap_or_else(|| CamLayout::new(0, 1, LayoutKind::Pip));
        let cams = seq.cameras().len().max(2);
        let custom = l.custom.and_then(|id| seq.custom_layout(id)).cloned();
        let (slots, name) = match (&l.kind, &custom) {
            (LayoutKind::Yours, Some(c)) => {
                let pick = |r: &str| c.ratios.iter().find(|x| x.0 == r).map(|x| x.1.clone());
                let first = c.ratios.first().map(|x| x.1.clone()).unwrap_or_default();
                (
                    [
                        pick("16:9").unwrap_or(first.clone()),
                        pick("9:16").unwrap_or(first.clone()),
                        pick("1:1").unwrap_or(first),
                    ],
                    format!("{} copy", c.name),
                )
            }
            _ => {
                // a built-in layout as slots: the screen behind, then the cameras, larger first
                let (w, h) = (1920.0, 1080.0);
                let a = l.arrange_at((w, h), 16.0 / 9.0, 0.5, cams, l.start_ms, None);
                let mut v = Vec::new();
                if a.screen_shown > 0.0 {
                    let r = a.screen.unwrap_or((0.0, 0.0, w, h));
                    v.push(CustomSlot {
                        fit: a.screen.is_some(),
                        ..slot(SlotShows::Screen, (r.0 / w, r.1 / h, r.2 / w, r.3 / h), SlotShape::Square)
                    });
                }
                let mut shown: Vec<(usize, lightair_render::edit::Slot)> =
                    (0..cams).map(|i| (i, a.camera(i))).filter(|(_, s)| s.opacity > 0.0).collect();
                shown.sort_by(|p, q| (q.1.rect.2 * q.1.rect.3).total_cmp(&(p.1.rect.2 * p.1.rect.3)));
                for (i, s) in shown {
                    let shape = if s.radius >= 0.45 {
                        SlotShape::Circle
                    } else if s.radius > 0.01 {
                        SlotShape::Rounded
                    } else {
                        SlotShape::Square
                    };
                    v.push(slot(
                        SlotShows::Camera(i as u8),
                        (s.rect.0 / w, s.rect.1 / h, s.rect.2 / w, s.rect.3 / h),
                        shape,
                    ));
                }
                ([v.clone(), v.clone(), v], format!("My {}", l.kind.name().to_lowercase()))
            }
        };
        let aspect = seq.size.0 as f32 / seq.size.1.max(1) as f32;
        let ratio = (0..3)
            .min_by(|a, b| (RATIOS[*a].1.ln() - aspect.ln()).abs().total_cmp(&(RATIOS[*b].1.ln() - aspect.ln()).abs()))
            .unwrap_or(0);
        let mut laid = [false; 3];
        laid[ratio] = true;
        if custom.is_some() {
            laid = [true; 3];
        }
        self.layout_maker = Some(Maker {
            id: lightair_model::Id::new(),
            name: None,
            start_name: name,
            ratio,
            slots,
            laid,
            picked: None,
            all: true,
            drag: None,
            guides: (None, None),
            stage: Rc::default(),
            stretch: self.seq().filter(|s| index < s.layouts.len()).map(|_| index),
        });
        cx.notify();
    }

    /// The name field, made once the maker is open (it needs the window).
    pub(super) fn sync_layout_maker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.layout_maker.as_mut() else { return };
        if m.name.is_none() {
            let name = m.start_name.clone();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
            input.update(cx, |s, cx| s.set_value(name, window, cx));
            m.name = Some(input);
        }
    }

    fn maker_stage(ratio: usize) -> (f32, f32) {
        let a = RATIOS[ratio].1;
        if STAGE.0 / STAGE.1 > a { (STAGE.1 * a, STAGE.1) } else { (STAGE.0, STAGE.0 / a) }
    }

    fn maker_mut(&mut self) -> Option<&mut Maker> {
        self.layout_maker.as_mut()
    }

    /// A slot added in the middle, picked.
    fn maker_add(&mut self, shows: SlotShows, cx: &mut Context<Self>) {
        let Some(m) = self.maker_mut() else { return };
        let (shape, rect) = match shows {
            SlotShows::Screen => (SlotShape::Square, (0.1, 0.1, 0.6, 0.6)),
            SlotShows::Speaker => (SlotShape::Circle, (0.04, 0.66, 0.16, 0.28)),
            _ => (SlotShape::Rounded, (0.62, 0.1, 0.3, 0.3)),
        };
        let r = m.ratio;
        m.slots[r].push(slot(shows, rect, shape));
        m.picked = Some(m.slots[r].len() - 1);
        cx.notify();
    }

    fn maker_set(&mut self, f: impl FnOnce(&mut CustomSlot), cx: &mut Context<Self>) {
        let Some(m) = self.maker_mut() else { return };
        let r = m.ratio;
        if let Some(s) = m.picked.and_then(|i| m.slots[r].get_mut(i)) {
            f(s);
        }
        cx.notify();
    }

    fn maker_ratio(&mut self, ratio: usize, cx: &mut Context<Self>) {
        let Some(m) = self.maker_mut() else { return };
        if !m.laid[ratio] {
            // first shown: the places of the shape shown now, kept where they are as fractions
            m.slots[ratio] = m.slots[m.ratio].clone();
            m.laid[ratio] = true;
        }
        m.ratio = ratio;
        m.picked = None;
        cx.notify();
    }

    /// The pointer at window `pos` while a slot is held: moved or sized, snapping.
    fn maker_drag_to(&mut self, pos: Point<Pixels>, snap: bool, cx: &mut Context<Self>) {
        let Some(m) = self.maker_mut() else { return };
        let (Some(d), Some(b)) = (m.drag, m.stage.get()) else { return };
        let (sw, sh) = (f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0));
        // (from where the pointer went down: the sheet itself may have moved since)
        let (dx, dy) = ((f32::from(pos.x) - d.from.0) / d.size.0, (f32::from(pos.y) - d.from.1) / d.size.1);
        let (x, y, w, h) = d.was;
        let mut r = match d.corner {
            None => (x + dx, y + dy, w, h),
            Some((right, bottom)) => {
                let (l, t, rr, bb) = (x, y, x + w, y + h);
                let (l, rr) = if right { (l, (rr + dx).max(l + 0.03)) } else { ((l + dx).min(rr - 0.03), rr) };
                let (t, bb) = if bottom { (t, (bb + dy).max(t + 0.03)) } else { ((t + dy).min(bb - 0.03), bb) };
                (l, t, rr - l, bb - t)
            }
        };
        // snapping: the frame's edges and centre, the other slots' edges and centres
        let mut guides = (None, None);
        if snap {
            let others: Vec<(f32, f32, f32, f32)> =
                m.slots[m.ratio].iter().enumerate().filter(|(i, _)| *i != d.slot).map(|(_, s)| s.rect).collect();
            let mut xs = vec![0.0, 0.5, 1.0];
            let mut ys = vec![0.0, 0.5, 1.0];
            for o in &others {
                xs.extend([o.0, o.0 + o.2 / 2.0, o.0 + o.2]);
                ys.extend([o.1, o.1 + o.3 / 2.0, o.1 + o.3]);
            }
            let near =
                |v: f32, lines: &[f32], scale: f32| lines.iter().copied().find(|l| ((l - v) * scale).abs() <= SNAP);
            match d.corner {
                None => {
                    for (edge, off) in [(r.0, 0.0), (r.0 + r.2 / 2.0, r.2 / 2.0), (r.0 + r.2, r.2)] {
                        if let Some(l) = near(edge, &xs, sw) {
                            r.0 = l - off;
                            guides.0 = Some(l);
                            break;
                        }
                    }
                    for (edge, off) in [(r.1, 0.0), (r.1 + r.3 / 2.0, r.3 / 2.0), (r.1 + r.3, r.3)] {
                        if let Some(l) = near(edge, &ys, sh) {
                            r.1 = l - off;
                            guides.1 = Some(l);
                            break;
                        }
                    }
                }
                Some((right, bottom)) => {
                    let ex = if right { r.0 + r.2 } else { r.0 };
                    if let Some(l) = near(ex, &xs, sw) {
                        if right {
                            r.2 = (l - r.0).max(0.03)
                        } else {
                            r.2 += r.0 - l;
                            r.0 = l
                        }
                        guides.0 = Some(l);
                    }
                    let ey = if bottom { r.1 + r.3 } else { r.1 };
                    if let Some(l) = near(ey, &ys, sh) {
                        if bottom {
                            r.3 = (l - r.1).max(0.03)
                        } else {
                            r.3 += r.1 - l;
                            r.1 = l
                        }
                        guides.1 = Some(l);
                    }
                }
            }
        }
        // inside the frame
        r.2 = r.2.clamp(0.03, 1.0);
        r.3 = r.3.clamp(0.03, 1.0);
        r.0 = r.0.clamp(0.0, 1.0 - r.2);
        r.1 = r.1.clamp(0.0, 1.0 - r.3);
        m.guides = guides;
        let ratio = m.ratio;
        if let Some(s) = m.slots[ratio].get_mut(d.slot) {
            s.rect = r;
        }
        cx.notify();
    }

    /// Saved: in the project (and Lightair's own layouts with All projects), the stretch it came
    /// from set to it (one undo step).
    fn maker_save(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.layout_maker.take() else { return };
        let name = m
            .name
            .as_ref()
            .map(|n| n.read(cx).value().to_string())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(m.start_name.clone());
        let ratios: Vec<(String, Vec<CustomSlot>)> =
            (0..3).filter(|i| m.laid[*i]).map(|i| (RATIOS[i].0.to_string(), m.slots[i].clone())).collect();
        let layout = CustomLayout { id: m.id, name: name.trim().to_string(), ratios };
        if m.all {
            keep(&layout);
        }
        let (id, stretch) = (layout.id, m.stretch);
        self.change(
            |s| {
                s.custom_layouts.retain(|c| c.id != id);
                s.custom_layouts.push(layout);
                if let Some(l) = stretch.and_then(|i| s.layouts.get_mut(i)) {
                    l.kind = LayoutKind::Yours;
                    l.custom = Some(id);
                }
            },
            cx,
        );
    }

    /// The Layout maker over the Editor, while it's open.
    pub(super) fn layout_maker_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.layout_maker.as_ref()?;
        let (sw, sh) = Self::maker_stage(m.ratio);
        let cams = self.cameras_n().max(2);
        let names = self.camera_names();
        let slots = &m.slots[m.ratio];
        // the stage: the slots, the guides
        let bounds = m.stage.clone();
        let mut stage = div()
            .id("ed-maker-stage")
            .relative()
            .w(px(sw))
            .h(px(sh))
            .rounded(px(6.))
            .bg(rgb(0x0E0E10))
            .border_1()
            .border_color(tok::border())
            .child(canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.maker_mut() {
                        m.picked = None;
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    this.maker_drag_to(ev.position, !ev.modifiers.alt, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.maker_mut() {
                        m.drag = None;
                        m.guides = (None, None);
                    }
                    cx.notify();
                }),
            );
        for (i, s) in slots.iter().enumerate() {
            let (x, y, w, h) = (s.rect.0 * sw, s.rect.1 * sh, s.rect.2 * sw, s.rect.3 * sh);
            let on = m.picked == Some(i);
            let (bg, text): (u32, String) = match &s.shows {
                SlotShows::Screen => (0x2A3346, "Screen".into()),
                SlotShows::Camera(c) => (cam_colour(*c as usize), camera_letter(*c as usize).to_string()),
                SlotShows::Speaker => (0xB8913A, "Speaker".into()),
                SlotShows::Picture(p) => (
                    0x444448,
                    std::path::Path::new(p).file_name().map_or("Picture".into(), |n| n.to_string_lossy().into_owned()),
                ),
            };
            let radius = match s.shape {
                SlotShape::Square => 3.0,
                SlotShape::Rounded => w.min(h) * 0.12,
                SlotShape::Circle => w.min(h) / 2.0,
            };
            let rect = s.rect;
            let mut el = div()
                .id(("ed-maker-slot", i))
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded(px(radius))
                .bg(rgb(bg))
                .when_some(s.border, |d, (c, _)| d.border_2().border_color(rgb(c)))
                .when(s.shadow > 0, |d| d.shadow_lg())
                .when(on, |d| d.border_2().border_color(tok::live()))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xFFFFFF))
                .cursor(CursorStyle::OpenHand)
                .child(text)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let Some(m) = this.maker_mut() else { return };
                        let Some(b) = m.stage.get() else { return };
                        let (bw, bh) = (f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0));
                        let p =
                            (f32::from(ev.position.x - b.origin.x) / bw, f32::from(ev.position.y - b.origin.y) / bh);
                        // near a corner: sized; elsewhere: moved
                        let near = |a: f32, b: f32, scale: f32| ((a - b) * scale).abs() <= GRAB;
                        let (right, bottom) = (near(p.0, rect.0 + rect.2, bw), near(p.1, rect.1 + rect.3, bh));
                        let (left, top) = (near(p.0, rect.0, bw), near(p.1, rect.1, bh));
                        let corner = ((left || right) && (top || bottom)).then_some((right, bottom));
                        m.picked = Some(i);
                        m.drag = Some(MakerDrag {
                            slot: i,
                            corner,
                            from: (f32::from(ev.position.x), f32::from(ev.position.y)),
                            size: (bw, bh),
                            was: rect,
                        });
                        cx.notify();
                    }),
                );
            if on {
                for (cx_, cy_) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                    el = el.child(
                        div()
                            .absolute()
                            .left(px(cx_ * w - 4.5))
                            .top(px(cy_ * h - 4.5))
                            .size(px(9.))
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(rgb(0x111111)),
                    );
                }
            }
            stage = stage.child(el);
        }
        if let Some(gx) = m.guides.0 {
            stage = stage.child(div().absolute().top_0().bottom_0().left(px(gx * sw)).w(px(1.)).bg(tok::live()));
        }
        if let Some(gy) = m.guides.1 {
            stage = stage.child(div().absolute().left_0().right_0().top(px(gy * sh)).h(px(1.)).bg(tok::live()));
        }
        // the tools above it
        let add = |id: &'static str, label: &'static str, shows: SlotShows, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .xsmall()
                .outline()
                .on_click(cx.listener(move |this, _, _, cx| this.maker_add(shows.clone(), cx)))
        };
        let next_cam = (0..cams).find(|c| !slots.iter().any(|s| s.shows == SlotShows::Camera(*c as u8))).unwrap_or(0);
        let me = cx.entity().downgrade();
        let tools = div()
            .flex()
            .items_center()
            .gap_1()
            .child(add("ed-maker-cam", "+ Camera", SlotShows::Camera(next_cam as u8), cx))
            .child(add("ed-maker-screen", "+ Screen", SlotShows::Screen, cx))
            .child(add("ed-maker-speaker", "+ Speaker", SlotShows::Speaker, cx))
            .child(Button::new("ed-maker-picture").label("+ Picture").xsmall().outline().on_click(move |_, _, cx| {
                let me = me.clone();
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Add picture".into()),
                });
                cx.spawn(async move |cx| {
                    if let Ok(Ok(Some(p))) = paths.await
                        && let Some(path) = p.first()
                    {
                        let file = path.to_string_lossy().into_owned();
                        let _ = me.update(cx, |this, cx| this.maker_add(SlotShows::Picture(file), cx));
                    }
                })
                .detach();
            }))
            .child(div().flex_1())
            .child(self.segmented(
                "ed-maker-ratio".into(),
                &[("16:9", 0usize), ("9:16", 1), ("1:1", 2)],
                m.ratio,
                |this, v, cx| this.maker_ratio(v, cx),
                cx,
            ));
        // the picked slot's settings and the layout's
        let picked = m.picked.and_then(|i| slots.get(i)).cloned();
        let field = |name: &'static str, ctl: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_h(px(28.))
                .child(div().w(px(64.)).flex_none().text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex_1().min_w_0().child(ctl))
        };
        // (as tall with a slot picked as without, so the sheet never changes size)
        let mut side = div().flex().flex_col().gap_2().w(px(300.)).h(px(430.)).flex_none();
        if let Some(s) = picked {
            let mut shows = div().flex().flex_wrap().gap_1();
            let mut options: Vec<(String, SlotShows, Option<usize>)> = vec![("Screen".into(), SlotShows::Screen, None)];
            for c in 0..cams {
                options.push((
                    names.get(c).cloned().unwrap_or_else(|| format!("Camera {}", camera_letter(c))),
                    SlotShows::Camera(c as u8),
                    Some(c),
                ));
            }
            options.push(("Speaker".into(), SlotShows::Speaker, None));
            for (n, (name, what, cam)) in options.into_iter().enumerate() {
                let on = s.shows == what;
                shows = shows.child(
                    div()
                        .id(("ed-maker-shows", n))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if on { tok::live() } else { tok::border() })
                        .bg(if on { tok::bg_raised() } else { tok::bg_app() })
                        .children(cam.map(|c| cam_dot(c, 14.)))
                        .child(div().max_w(px(70.)).truncate().text_size(px(11.)).child(name))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let what = what.clone();
                            this.maker_set(|s| s.shows = what, cx)
                        })),
                );
            }
            side = side
                .child(label("SLOT"))
                .child(field("Shows", shows.into_any_element()))
                .child(field(
                    "Shape",
                    self.segmented(
                        "ed-maker-shape".into(),
                        &[
                            ("Square", SlotShape::Square),
                            ("Rounded", SlotShape::Rounded),
                            ("Circle", SlotShape::Circle),
                        ],
                        s.shape,
                        |this, v, cx| this.maker_set(|s| s.shape = v, cx),
                        cx,
                    )
                    .into_any_element(),
                ))
                .child(field(
                    "Border",
                    self.segmented(
                        "ed-maker-border".into(),
                        &[("None", 0u8), ("Thin", 1), ("Thick", 2)],
                        match s.border {
                            None => 0,
                            Some((_, w)) if w < 0.006 => 1,
                            _ => 2,
                        },
                        |this, v, cx| {
                            this.maker_set(
                                |s| s.border = [None, Some((0xFFFFFF, 0.003)), Some((0xFFFFFF, 0.008))][v as usize],
                                cx,
                            )
                        },
                        cx,
                    )
                    .into_any_element(),
                ))
                .child(field(
                    "Shadow",
                    self.segmented(
                        "ed-maker-shadow".into(),
                        &[("None", 0u8), ("Soft", 1), ("Strong", 2)],
                        s.shadow,
                        |this, v, cx| this.maker_set(|s| s.shadow = v, cx),
                        cx,
                    )
                    .into_any_element(),
                ))
                .child(field(
                    "Fit",
                    self.segmented(
                        "ed-maker-fit".into(),
                        &[("Fill", false), ("Fit", true)],
                        s.fit,
                        |this, v, cx| this.maker_set(|s| s.fit = v, cx),
                        cx,
                    )
                    .into_any_element(),
                ))
                .child(
                    div().flex().justify_end().child(
                        Button::new("ed-maker-remove")
                            .label("Remove slot")
                            .icon(ui::icon("trash"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(m) = this.maker_mut() {
                                    let r = m.ratio;
                                    if let Some(i) = m.picked.take()
                                        && i < m.slots[r].len()
                                    {
                                        m.slots[r].remove(i);
                                    }
                                }
                                cx.notify();
                            })),
                    ),
                )
                .child(div().h(px(1.)).bg(tok::border()));
        } else {
            side = side.child(
                div()
                    .flex_1()
                    .child(super::looks::line("Pick a slot to set what it shows and how it looks, or add one above.")),
            );
        }
        side = side
            .child(label("LAYOUT"))
            .children(m.name.as_ref().map(|n| field("Name", Input::new(n).xsmall().into_any_element())))
            .child(field(
                "Keep in",
                self.segmented(
                    "ed-maker-keep".into(),
                    &[("This project", false), ("All projects", true)],
                    m.all,
                    |this, v, cx| {
                        if let Some(m) = this.maker_mut() {
                            m.all = v;
                        }
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            ))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("ed-maker-cancel").label("Cancel").small().outline().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.layout_maker = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("ed-maker-save")
                            .label("Save layout")
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.maker_save(cx))),
                    ),
            );
        let left = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(tools)
            .child(stage)
            .child(div().text_size(px(11.5)).text_color(tok::text_tertiary()).child("Drag a slot to move it, its corners to size it; it snaps to the edges, the centre and the other slots. ⌥ drags without snapping."));
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                // (anchored at the top: picking a slot grows the side, never moving the stage)
                .items_start()
                .pt(px(96.))
                .justify_center()
                .bg(hsla(0., 0., 0., 0.5))
                .occlude()
                .child(
                    div()
                        .id("ed-layout-maker")
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .child(
                            div()
                                .h(px(40.))
                                .flex()
                                .items_center()
                                .px_4()
                                .border_b_1()
                                .border_color(tok::border())
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Layout maker"),
                        )
                        .child(div().flex().gap_5().p_4().child(left).child(side)),
                )
                .into_any_element(),
        )
    }
}
