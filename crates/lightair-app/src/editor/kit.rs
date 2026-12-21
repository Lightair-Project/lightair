//! The inspector's controls: number fields dragged (or stepped) to change, segmented choices,
//! underlined tabs, section titles. A drag on a field is one undo step.

use std::rc::Rc;

use super::*;

/// How a property is shown and typed: its value times `scale` plus `offset` ("32%" for a scale
/// of 0.32; "+5" for a contrast of 1.05), and the grid it snaps to.
fn display_of(prop: &str) -> (f32, f32, f32) {
    match prop {
        "scale" | "opacity" | "volume" | "brightness" | "temperature" | "vignette" | "blur" => (100.0, 0.0, 1.0),
        p if p.starts_with("crop.") => (100.0, 0.0, 1.0),
        "contrast" | "saturation" => (100.0, -100.0, 1.0),
        "x" | "y" | "rotation" | "tilt.x" | "tilt.y" => (1.0, 0.0, 1.0),
        p if p.starts_with("grade.") => (100.0, 0.0, 1.0),
        p if p.starts_with("key.") => (100.0, 0.0, 1.0),
        // an effect's strength (a LUT's, …): a percentage
        p if p.starts_with("fx.") && p.ends_with(".amount") => (100.0, 0.0, 1.0),
        p if p.starts_with("mask.") && (p.ends_with(".rotation")) => (1.0, 0.0, 1.0),
        p if p.starts_with("mask.") => (100.0, 0.0, 1.0),
        "speed" => (1.0, 0.0, 0.0),
        // an effect's setting: its own units, not snapped
        _ => (1.0, 0.0, 0.0),
    }
}

impl crate::number_field::Host for EditSession {
    fn fields_of(&mut self) -> &mut crate::number_field::Fields<Self> {
        &mut self.number_fields
    }

    /// A drag on a field: the project before it, its one undo step.
    fn begin_gesture(&mut self, _: &mut Context<Self>) {
        self.field_before = self.version();
    }

    /// The drag ended: what it changed is one undo step.
    fn end_gesture(&mut self, _: &mut Context<Self>) {
        if let Some(before) = self.field_before.take()
            && self.version().as_ref() != Some(&before)
        {
            self.undo.push(before);
            self.redo.clear();
        }
    }

    fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
    }
}

impl EditSession {
    /// One speed for `group` ([`one_speed`]).
    #[cfg(test)]
    pub(super) fn one_speed(s: &mut lightair_render::sequence::Sequence, group: &[Id], speed: f32) -> bool {
        one_speed(s, group, speed)
    }

    /// A labelled number field (Live's: drag it, type it with sums and units, double-click for
    /// its default).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn number(
        &self,
        key: SharedString,
        name: &'static str,
        value: f32,
        text: String,
        step: f32,
        snap: f32,
        reset: Option<f32>,
        apply: crate::number_field::Apply<Self>,
        cx: &mut Context<Self>,
    ) -> Div {
        let field = crate::number_field::Field { key, label: div().into_any_element(), value, text, step, snap, reset, apply };
        row_of(name).child(div().flex_1().min_w_0().child(crate::number_field::field(&self.number_fields, field, cx)))
    }

    /// One of several, as a segmented control.
    pub(super) fn segmented<T: Copy + PartialEq + 'static>(
        &self,
        id: SharedString,
        options: &[(&'static str, T)],
        current: T,
        on: impl Fn(&mut Self, T, &mut Context<Self>) + Copy + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut row = div().flex().flex_wrap().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_app()).border_1().border_color(tok::border());
        for (n, (text, v)) in options.iter().enumerate() {
            let (v, sel) = (*v, *v == current);
            row = row.child(
                div()
                    .id(SharedString::from(format!("{id}-{n}")))
                    .flex_grow(1.0)
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(sel, |d| d.bg(tok::bg_raised()).text_color(tok::text()).font_weight(FontWeight::MEDIUM).shadow_sm())
                    .when(!sel, |d| d.text_color(tok::text().opacity(0.72)).hover(|d| d.text_color(tok::text())))
                    .child(*text)
                    .on_click(cx.listener(move |this, _, _, cx| on(this, v, cx))),
            );
        }
        row
    }

    /// Tabs: their names in a row, the one shown underlined.
    pub(super) fn tab_bar(
        &self,
        options: &[(&'static str, InspectorTab)],
        current: InspectorTab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut moving = false;
        // no scroll bar: the row scrolls under its fade, and a newly chosen tab is brought into view
        let chosen = options.iter().position(|(_, t)| *t == current);
        if self.tab_in_view.get() != chosen {
            self.tab_in_view.set(chosen);
            if let Some(n) = chosen {
                self.tab_scroll.scroll_to_item(n);
            }
        }
        let mut row = div().id("ed-tabs").flex().items_end().gap_3().px_3().h(px(32.)).overflow_x_scroll().track_scroll(&self.tab_scroll);
        for (n, (text, t)) in options.iter().enumerate() {
            let (t, sel) = (*t, *t == current);
            // the underline fades in under the tab chosen and out under the one let go
            let now = std::time::Instant::now();
            let lit = ui::motion::remembered(&ElementId::from(("ed-tab-lit", n)), if sel { 1.0 } else { 0.0 }, now);
            moving |= lit.moving(now);
            row = row.child(
                div()
                    .id(("ed-tab", n))
                    .flex_none()
                    .pb(px(7.))
                    .border_b_2()
                    .border_color(tok::live().opacity(lit.value(now)))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(sel, |d| d.text_color(tok::text()).font_weight(FontWeight::SEMIBOLD))
                    .when(!sel, |d| d.text_color(tok::text().opacity(0.72)).hover(|d| d.text_color(tok::text())))
                    .child(*text)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = t;
                        cx.notify();
                    })),
            );
        }
        // more tabs than fit: the row scrolls, faded at its edge (nothing is cut off unseen)
        div()
            .relative()
            .child(row.pr_6())
            .child(div().absolute().child(ui::motion::ticking(moving)))
            .child(
                div().absolute().top_0().right_0().w(px(28.)).h(px(32.)).bg(linear_gradient(
                    90.,
                    linear_color_stop(tok::bg_panel().opacity(0.0), 0.),
                    linear_color_stop(tok::bg_panel(), 1.),
                )),
            )
            .into_any_element()
    }

    /// The inspector's head: what's selected, and what it is.
    pub(super) fn inspector_head(&self, icon: &'static str, name: String, detail: String) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .pt_3()
            .pb_2()
            .child(div().size(px(28.)).flex_none().rounded(px(7.)).bg(tok::bg_raised()).flex().items_center().justify_center().child(ui::icon(icon).size(px(14.)).text_color(tok::text_secondary())))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(detail)),
            )
            .into_any_element()
    }
}

// ------------------------------------------------------------ keys per field

use lightair_render::sequence::Clip;

/// A property's own value (without keys).
pub(super) fn base_of(c: &Clip, p: &str) -> f32 {
    let f = c.filter;
    match p {
        "x" => c.transform.x,
        "y" => c.transform.y,
        "scale" => c.transform.scale,
        "rotation" => c.transform.rotation,
        "opacity" => c.transform.opacity,
        "volume" => c.volume,
        "brightness" => f.brightness,
        "contrast" => f.contrast,
        "saturation" => f.saturation,
        "temperature" => f.temperature,
        "vignette" => f.vignette,
        "blur" => f.blur,
        "crop.l" => c.crop.0,
        "crop.t" => c.crop.1,
        "crop.r" => c.crop.2,
        "crop.b" => c.crop.3,
        "speed" => c.speed,
        "tilt.x" => c.tilt.0,
        "tilt.y" => c.tilt.1,
        p if p.starts_with("grade.") => c.grade.as_ref().and_then(|g| wheel_value(g, p)).unwrap_or(0.0),
        p if p.starts_with("key.") => key_value(c, &p[4..]).unwrap_or(0.0),
        p if p.starts_with("mask.") => mask_value(c, p).unwrap_or(0.0),
        _ => effect_setting(c, p).map_or(0.0, |(n, k)| c.effects.get(n).and_then(|e| e.settings.get(k)).and_then(serde_json::Value::as_f64).unwrap_or(0.0) as f32),
    }
}

fn set_base(c: &mut Clip, p: &str, v: f32) {
    match p {
        "x" => c.transform.x = v,
        "y" => c.transform.y = v,
        "scale" => c.transform.scale = v,
        "rotation" => c.transform.rotation = v,
        "opacity" => c.transform.opacity = v,
        "volume" => c.volume = v,
        "brightness" => c.filter.brightness = v,
        "contrast" => c.filter.contrast = v,
        "saturation" => c.filter.saturation = v,
        "temperature" => c.filter.temperature = v,
        "vignette" => c.filter.vignette = v,
        "blur" => c.filter.blur = v,
        "crop.l" => c.crop.0 = v,
        "crop.t" => c.crop.1 = v,
        "crop.r" => c.crop.2 = v,
        "crop.b" => c.crop.3 = v,
        "speed" => c.speed = v.clamp(0.1, 16.0),
        "tilt.x" => c.tilt.0 = v.clamp(-89.0, 89.0),
        "tilt.y" => c.tilt.1 = v.clamp(-89.0, 89.0),
        p if p.starts_with("grade.") => {
            let g = c.grade.get_or_insert_with(Default::default);
            if let Some(w) = wheel_mut(g, p) {
                *w = v;
            }
            if g.is_none() {
                c.grade = None;
            }
        }
        p if p.starts_with("key.") => {
            use lightair_render::sequence::Keyer;
            match (&mut c.key, &p[4..]) {
                (Some(Keyer::Chroma { similarity, .. }), "similarity") => *similarity = v,
                (Some(Keyer::Chroma { smoothness, .. }), "smoothness") => *smoothness = v,
                (Some(Keyer::Chroma { spill, .. }), "spill") => *spill = v,
                (Some(Keyer::Chroma { wrap, .. }), "wrap") => *wrap = v,
                (Some(Keyer::Chroma { clip_black, .. }), "clip_black") => *clip_black = v,
                (Some(Keyer::Chroma { clip_white, .. }), "clip_white") => *clip_white = v,
                (Some(Keyer::Luma { low, .. }), "low") => *low = v,
                (Some(Keyer::Luma { high, .. }), "high") => *high = v,
                (Some(Keyer::Luma { softness, .. }), "softness") => *softness = v,
                _ => {}
            }
        }
        p if p.starts_with("mask.") => {
            if let Some((id, k)) = p[5..].split_once('.')
                && let Some(m) = c.masks.iter_mut().find(|m| m.id.to_string() == id)
            {
                match k {
                    "x" => m.x = v,
                    "y" => m.y = v,
                    "w" => m.w = v.max(0.01),
                    "h" => m.h = v.max(0.01),
                    "rotation" => m.rotation = v,
                    "feather" => m.feather = v.max(0.0),
                    "opacity" => m.opacity = v.clamp(0.0, 1.0),
                    _ => {}
                }
            }
        }
        _ => {
            if let Some((n, k)) = effect_setting(c, p).map(|(n, k)| (n, k.to_string()))
                && let Some(e) = c.effects.get_mut(n)
            {
                e.settings.insert(k, serde_json::json!(v));
            }
        }
    }
}

/// "grade.<lift|gamma|gain|offset>.<r|g|b|master>": that wheel's value; or "grade.temperature",
/// "grade.tint", "grade.contrast".
pub(super) fn wheel_value(g: &lightair_render::grade::Grade, p: &str) -> Option<f32> {
    match p {
        "grade.temperature" => return Some(g.temperature),
        "grade.tint" => return Some(g.tint),
        "grade.contrast" => return Some(g.contrast),
        _ => {}
    }
    let (w, k) = p.strip_prefix("grade.")?.split_once('.')?;
    let w = match w {
        "lift" => &g.lift,
        "gamma" => &g.gamma,
        "gain" => &g.gain,
        "offset" => &g.offset,
        _ => return None,
    };
    Some(match k {
        "r" => w.r,
        "g" => w.g,
        "b" => w.b,
        "master" => w.master,
        _ => return None,
    })
}

fn wheel_mut<'a>(g: &'a mut lightair_render::grade::Grade, p: &str) -> Option<&'a mut f32> {
    match p {
        "grade.temperature" => return Some(&mut g.temperature),
        "grade.tint" => return Some(&mut g.tint),
        "grade.contrast" => return Some(&mut g.contrast),
        _ => {}
    }
    let (w, k) = p.strip_prefix("grade.")?.split_once('.')?;
    let w = match w {
        "lift" => &mut g.lift,
        "gamma" => &mut g.gamma,
        "gain" => &mut g.gain,
        "offset" => &mut g.offset,
        _ => return None,
    };
    Some(match k {
        "r" => &mut w.r,
        "g" => &mut w.g,
        "b" => &mut w.b,
        "master" => &mut w.master,
        _ => return None,
    })
}

/// A key's setting ("similarity", "low", …), when the clip has that kind of key.
fn key_value(c: &Clip, k: &str) -> Option<f32> {
    use lightair_render::sequence::Keyer;
    match (c.key.as_ref()?, k) {
        (Keyer::Chroma { similarity, .. }, "similarity") => Some(*similarity),
        (Keyer::Chroma { smoothness, .. }, "smoothness") => Some(*smoothness),
        (Keyer::Chroma { spill, .. }, "spill") => Some(*spill),
        (Keyer::Chroma { wrap, .. }, "wrap") => Some(*wrap),
        (Keyer::Chroma { clip_black, .. }, "clip_black") => Some(*clip_black),
        (Keyer::Chroma { clip_white, .. }, "clip_white") => Some(*clip_white),
        (Keyer::Luma { low, .. }, "low") => Some(*low),
        (Keyer::Luma { high, .. }, "high") => Some(*high),
        (Keyer::Luma { softness, .. }, "softness") => Some(*softness),
        _ => None,
    }
}

/// "mask.<id>.<x|y|w|h|rotation|feather|opacity>": that mask's value.
fn mask_value(c: &Clip, p: &str) -> Option<f32> {
    let (id, k) = p.strip_prefix("mask.")?.split_once('.')?;
    let m = c.masks.iter().find(|m| m.id.to_string() == id)?;
    Some(match k {
        "x" => m.x,
        "y" => m.y,
        "w" => m.w,
        "h" => m.h,
        "rotation" => m.rotation,
        "feather" => m.feather,
        "opacity" => m.opacity,
        _ => return None,
    })
}

/// "fx.<id>.<setting>": the effect's place in the clip's effects, and the setting.
fn effect_setting<'a>(c: &Clip, p: &'a str) -> Option<(usize, &'a str)> {
    let rest = p.strip_prefix("fx.")?;
    let (id, k) = rest.split_once('.')?;
    Some((c.effects.iter().position(|e| e.id.to_string() == id)?, k))
}

/// A property's value at `t`.
pub(super) fn prop_value(c: &Clip, p: &str, t: u64) -> f32 {
    if p == "volume" { c.volume_at(t) } else { c.prop_at(p, t, base_of(c, p)) }
}

/// Sets a property at `t`: its key there when it's keyed, else its one value.
pub(super) fn set_prop(c: &mut Clip, p: &str, t: u64, v: f32) {
    if p == "volume" {
        c.set_volume_at(t, v);
    } else if !c.set_key(p, t, v) {
        set_base(c, p, v);
    }
}

pub(super) fn has_key(c: &Clip, p: &str, t: u64) -> bool {
    if p == "volume" {
        let at = t.saturating_sub(c.start_ms);
        c.volume_keys.iter().any(|k| k.at_ms.abs_diff(at) < 40)
    } else {
        c.has_key(p, t)
    }
}

fn key_times(c: &Clip, p: &str) -> Vec<u64> {
    if p == "volume" { c.volume_keys.iter().map(|k| k.at_ms).collect() } else { c.keys_of(p).iter().map(|k| k.at_ms).collect() }
}

/// A key for `p` at `t`, or the one there taken away.
pub(super) fn toggle_prop(c: &mut Clip, p: &str, t: u64) {
    if p == "volume" {
        let rel = t.saturating_sub(c.start_ms).min(c.len_ms());
        if let Some(i) = c.volume_keys.iter().position(|k| k.at_ms.abs_diff(rel) < 40) {
            let gone = c.volume_keys.remove(i);
            if c.volume_keys.is_empty() {
                c.volume = gone.volume;
            }
        } else {
            let volume = c.volume_at(t);
            c.volume_keys.push(lightair_render::sequence::VolumeKey { at_ms: rel, volume, bend: 0.0 });
            c.volume_keys.sort_by_key(|k| k.at_ms);
        }
        return;
    }
    let mut b = base_of(c, p);
    c.toggle_key(p, t, &mut b);
    set_base(c, p, b);
}

impl EditSession {
    /// A number field of a clip's property, keyable: its value at the playhead (dragged or
    /// stepped by `delta`, within `range`), and ‹ ◇ › for its keys.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn keyed(&self, c: &Clip, prop: impl Into<String>, name: &'static str, fmt: Rc<dyn Fn(f32) -> String>, delta: f32, range: (f32, f32), cx: &mut Context<Self>) -> Div {
        let prop: String = prop.into();
        let at_key = c.start_ms <= self.playhead && self.playhead < c.end_ms() && has_key(c, &prop, self.playhead);
        row_of(name)
            .child(div().flex_1().min_w_0().child(self.keyed_field(c, &prop, None, fmt, delta, range, cx)))
            // at a key: how it moves on to the next
            .when(at_key, |d| d.children(self.ease_control(c, std::slice::from_ref(&prop), cx)))
    }

    /// Two keyable numbers on one row ("Position": X and Y), each named inside its field and
    /// keyed by its own ◇.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn keyed_pair(
        &self,
        c: &Clip,
        name: &'static str,
        (a, a_name): (&str, &'static str),
        (b, b_name): (&str, &'static str),
        fmt: Rc<dyn Fn(f32) -> String>,
        delta: f32,
        range: (f32, f32),
        cx: &mut Context<Self>,
    ) -> Div {
        row_of(name)
            .child(div().flex_1().min_w_0().child(self.keyed_field(c, a, Some(a_name), fmt.clone(), delta, range, cx)))
            .child(div().flex_1().min_w_0().child(self.keyed_field(c, b, Some(b_name), fmt, delta, range, cx)))
    }

    /// One keyable number's field (its row is the caller's), named inside it when `inner` is.
    #[allow(clippy::too_many_arguments)]
    fn keyed_field(&self, c: &Clip, prop: &str, inner: Option<&'static str>, fmt: Rc<dyn Fn(f32) -> String>, delta: f32, range: (f32, f32), cx: &mut Context<Self>) -> Stateful<Div> {
        let prop: String = prop.to_string();
        let (cid, t) = (c.id, self.playhead);
        let v = prop_value(c, &prop, t);
        let (scale, offset, snap) = display_of(&prop);
        // its default: a new clip's (an effect's, a key's or a mask's setting has none here)
        let own = !["fx.", "key.", "mask."].iter().any(|k| prop.starts_with(k));
        let reset = own.then(|| base_of(&Clip::new(Id::nil(), 0, 1), &prop) * scale + offset);
        let p = prop.clone();
        let apply: crate::number_field::Apply<Self> = Rc::new(move |this, shown, cx| {
            let at = this.playhead;
            let v = ((shown - offset) / scale).clamp(range.0, range.1);
            let targets = this.keyed_clips(cid, &p);
            this.change(
                |s| {
                    for id in &targets {
                        if let Some(c) = s.clip_mut(*id) {
                            set_prop(c, &p, at, v);
                        }
                    }
                },
                cx,
            )
        });
        let key = SharedString::from(format!("ed-k-{prop}"));
        let label = div().children(inner).into_any_element();
        // a step was 6 points of drag
        let field = crate::number_field::Field { key, label, value: v * scale + offset, text: fmt(v), step: delta * scale / 6.0, snap, reset, apply };
        // its ◇ inside it, at the right
        crate::number_field::field(&self.number_fields, field, cx).child(self.key_diamond(c, vec![prop], cx))
    }

    /// ‹ ◇ › for a section's properties (its title): the previous and next key of any of them,
    /// and one ◇ that keys them all at the playhead.
    fn key_control(&self, c: &Clip, props: Vec<String>, cx: &mut Context<Self>) -> Div {
        let t = self.playhead;
        let inside = c.start_ms <= t && t < c.end_ms();
        let rel = t.saturating_sub(c.start_ms);
        let times: Vec<u64> = props.iter().flat_map(|p| key_times(c, p)).collect();
        let prev = times.iter().filter(|k| **k + 40 < rel).max().map(|k| c.start_ms + k);
        let next = times.iter().filter(|k| **k > rel + 40).min().map(|k| c.start_ms + k);
        let here = props.iter().all(|p| has_key(c, p, t));
        let id = props.join("+");
        let arrow = |icon: &'static str, to: Option<u64>, n: usize, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("ed-kn-{id}-{n}")))
                .w(px(12.))
                .flex()
                .justify_center()
                .text_color(if to.is_some() { tok::text_secondary() } else { tok::text_tertiary() })
                .when(to.is_some(), |d| d.cursor_pointer().hover(|d| d.text_color(tok::text())))
                .child(ui::icon(icon).size(px(11.)))
                .on_click(cx.listener(move |this, _, _, cx| if let Some(to) = to { this.seek(to, cx) }))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .child(arrow("chevron-left", prev, 0, cx))
            .child(self.key_diamond(c, props.clone(), cx))
            .child(arrow("chevron-right", next, 1, cx))
            // at a key: how it moves on to the next
            .when(here && inside, |d| d.children(self.ease_control(c, &props, cx)))
    }

    /// ◇ for `props`: keys them at the playhead (all, or all taken away), filled in Lightair red
    /// where there's a key there. A click on it never starts a field's drag.
    pub(super) fn key_diamond(&self, c: &Clip, props: Vec<String>, cx: &mut Context<Self>) -> Stateful<Div> {
        let (cid, t) = (c.id, self.playhead);
        let inside = c.start_ms <= t && t < c.end_ms();
        let here = props.iter().all(|p| has_key(c, p, t));
        let keyed = props.iter().any(|p| !key_times(c, p).is_empty());
        let id = props.join("+");
        div()
            .id(SharedString::from(format!("ed-kd-{id}")))
            .size(px(20.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .when(inside, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_selected())))
            .when(here, |d| d.bg(tok::live().opacity(0.18)))
            .child(ui::icon("diamond").size(px(12.)).text_color(if here { tok::live() } else if keyed { tok::text() } else { tok::text_secondary() }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                let at = this.playhead;
                if !this.seq().and_then(|s| s.clip(cid)).is_some_and(|c| c.start_ms <= at && at < c.end_ms()) {
                    this.note = Some("Move the playhead over the clip to key it there.".into());
                    cx.notify();
                    return;
                }
                let ps = props.clone();
                let targets = ps.first().map(|p| this.keyed_clips(cid, p)).unwrap_or_else(|| vec![cid]);
                this.change(
                    |s| {
                        // a section's: all keyed there, or all taken away (as on the clip picked,
                        // and its linked clips for speed)
                        let all = s.clip(cid).is_some_and(|c| ps.iter().all(|p| has_key(c, p, at)));
                        for id in &targets {
                            if let Some(c) = s.clip_mut(*id) {
                                for p in &ps {
                                    if has_key(c, p, at) == all {
                                        toggle_prop(c, p, at);
                                    }
                                }
                            }
                        }
                    },
                    cx,
                )
            }))
    }

    /// A section's title with ‹ ◇ › for all its properties at once.
    pub(super) fn keyed_title(&self, c: &Clip, title: &'static str, props: &[&str], cx: &mut Context<Self>) -> Div {
        self.keyed_title_hint(c, title, props, None, cx)
    }

    /// A keyed section's title, with an ⓘ after its name when there's a `tip`.
    pub(super) fn keyed_title_hint(&self, c: &Clip, title: &'static str, props: &[&str], tip: Option<&'static str>, cx: &mut Context<Self>) -> Div {
        super::looks::ruled(div().flex().items_end())
            .child(super::looks::title_text(title).when_some(tip, super::looks::with_hint).flex_1())
            .child(self.key_control(c, props.iter().map(|p| p.to_string()).collect(), cx))
    }
}

/// A row with its name at the left (a number's, a pair's).
pub(super) fn row_of(name: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .child(div().w(px(76.)).flex_none().text_size(px(12.)).text_color(tok::text().opacity(0.82)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
}

/// One speed for `group` (a clip and the clips linked with it): any ramp they had goes.
/// None changes if one of them would run into the clip after it.
pub(super) fn one_speed(s: &mut lightair_render::sequence::Sequence, group: &[Id], speed: f32) -> bool {
    let before = s.clone();
    for id in group {
        if let Some(c) = s.clip_mut(*id) {
            c.anim.remove("speed");
        }
    }
    if group.iter().all(|id| s.set_speed(*id, speed)) {
        return true;
    }
    *s = before;
    false
}
