//! The number field Live's inspector and the Editor's share: a label and a value, dragged
//! sideways to change it (⇧ ten times faster, ⌥ finer; one undo step per drag), clicked to type
//! one (with sums and units: "120+40", "50%", "1.5 s"; Enter or clicking away keeps it, Escape
//! doesn't), double-clicked to go back to its default where it has one.
//!
//! The view that shows one keeps a `Fields` (the field being dragged or typed) and hands it
//! back through `fields_of`; what a value does is the caller's `apply`.

use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::ui::tok;

/// What a new value does (given the view and its value).
pub type Apply<V> = Rc<dyn Fn(&mut V, f32, &mut Context<V>)>;

/// A field being dragged: where the drag began, the value then, how much a point of travel
/// changes it, the values' grid, and whether it has moved yet.
pub struct Drag<V> {
    key: SharedString,
    x0: f32,
    v0: f32,
    step: f32,
    snap: f32,
    moved: bool,
    apply: Apply<V>,
}

/// A field being typed into.
pub struct Typing<V> {
    key: SharedString,
    input: Entity<InputState>,
    apply: Apply<V>,
    _events: Subscription,
}

/// The field being dragged or typed, kept by the view that shows fields.
pub struct Fields<V> {
    pub drag: Option<Drag<V>>,
    pub typing: Option<Typing<V>>,
}

impl<V> Default for Fields<V> {
    fn default() -> Self {
        Fields { drag: None, typing: None }
    }
}

/// What a view that shows number fields does around them.
pub trait Host: Sized + 'static {
    fn fields_of(&mut self) -> &mut Fields<Self>;
    /// A drag began changing a value (one undo step until `end_gesture`).
    fn begin_gesture(&mut self, cx: &mut Context<Self>);
    fn end_gesture(&mut self, cx: &mut Context<Self>);
    /// Where the keys go back to once typing ends.
    fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// One field's look and value.
pub struct Field<V> {
    pub key: SharedString,
    pub label: AnyElement,
    pub value: f32,
    /// What it shows (the value with its unit).
    pub text: String,
    /// The change per point dragged.
    pub step: f32,
    /// Values are multiples of this.
    pub snap: f32,
    /// Its default, for a double-click.
    pub reset: Option<f32>,
    pub apply: Apply<V>,
}

/// A number as typed: "120", "-0.5", "50%", "12px", "90°", "1.5 s", or a sum of them
/// ("120+40", "1920/2", "(3+1)*2"). `None` when it isn't one.
pub fn parse(text: &str) -> Option<f32> {
    let cleaned: String = text
        .trim()
        .replace(',', ".")
        .replace('×', "*")
        .replace('−', "-")
        .chars()
        .filter(|c| !matches!(c, '%' | '°' | ' '))
        .collect();
    let cleaned = cleaned.replace("px", "").replace("fps", "").replace('s', "");
    let mut p = Sum { chars: cleaned.chars().collect(), at: 0 };
    let v = p.sum()?;
    (p.at == p.chars.len() && v.is_finite()).then_some(v as f32)
}

/// A small reader of sums: + − × ÷ and brackets over numbers.
struct Sum {
    chars: Vec<char>,
    at: usize,
}

impl Sum {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.at += 1;
            let r = self.product()?;
            v = if op == '+' { v + r } else { v - r };
        }
        Some(v)
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        while let Some(op @ ('*' | '/' | 'x')) = self.peek() {
            self.at += 1;
            let r = self.unary()?;
            v = if op == '/' { v / r } else { v * r };
        }
        Some(v)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek()? {
            '-' => {
                self.at += 1;
                Some(-self.unary()?)
            }
            '+' => {
                self.at += 1;
                self.unary()
            }
            '(' => {
                self.at += 1;
                let v = self.sum()?;
                (self.peek() == Some(')')).then(|| self.at += 1)?;
                Some(v)
            }
            _ => {
                let start = self.at;
                while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                    self.at += 1;
                }
                self.chars[start..self.at].iter().collect::<String>().parse().ok()
            }
        }
    }
}

/// A number field as `V` shows it.
pub fn field<V: Host>(fields: &Fields<V>, f: Field<V>, cx: &mut Context<V>) -> Stateful<Div> {
    let Field { key, label, value, text, step, snap, reset, apply } = f;
    let editing = fields.typing.as_ref().filter(|e| e.key == key).map(|e| e.input.clone());
    let scrubbing = fields.drag.as_ref().is_some_and(|s| s.key == key);
    let weak = cx.weak_entity();
    // the border fades in while it's edited or scrubbed, and out after
    let (lit, moving) = {
        let now = std::time::Instant::now();
        let e = crate::ui::motion::remembered(
            &ElementId::Name(format!("numfield-lit-{key}").into()),
            if editing.is_some() || scrubbing { 1.0 } else { 0.0 },
            now,
        );
        (e.value(now), e.moving(now))
    };
    div()
        .id(ElementId::Name(key.clone()))
        .relative()
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(24.))
        .min_w_0()
        .pl_2()
        .pr_1()
        .rounded(px(5.))
        .bg(tok::bg_raised())
        // an edge at rest, so the field stands out from the panel; brighter while it's worked
        .border_1()
        .border_color(crate::ui::motion::mix_color(tok::bg_selected(), tok::border_strong(), lit))
        .child(div().absolute().child(crate::ui::motion::ticking(moving)))
        .hover(|d| d.border_color(tok::border_strong()))
        .child(div().flex().flex_none().items_center().text_size(px(11.)).text_color(tok::text_secondary()).child(label))
        .map(|d| match editing {
            Some(input) => d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .on_key_down(cx.listener(|this: &mut V, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            cx.stop_propagation();
                            finish(this, false, window, cx);
                        }
                    }))
                    .child(TextInput::new(&input).appearance(false).xsmall()),
            ),
            None => {
                let reset_apply = apply.clone();
                d.cursor(CursorStyle::ResizeLeftRight)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .font_family(crate::ui::MONO)
                            .child(text),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this: &mut V, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            // a double-click: its default
                            if ev.click_count == 2
                                && let Some(r) = reset
                            {
                                this.fields_of().drag = None;
                                (reset_apply)(this, r, cx);
                                cx.notify();
                                return;
                            }
                            let x0 = f32::from(ev.position.x);
                            let key = key.clone();
                            this.fields_of().drag =
                                Some(Drag { key, x0, v0: value, step, snap, moved: false, apply: apply.clone() });
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this: &mut V, _, window, cx| drag_up(this, window, cx)),
                    )
            }
        })
        // while dragged: the pointer followed anywhere in the window
        .when(scrubbing, |d| {
            d.child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let w = weak.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble {
                                let _ = w.update(cx, |this, cx| drag_move(this, ev, cx));
                            }
                        });
                        let w = weak.clone();
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                                let _ = w.update(cx, |this, cx| drag_up(this, window, cx));
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
        })
}

fn drag_move<V: Host>(view: &mut V, ev: &MouseMoveEvent, cx: &mut Context<V>) {
    let Some(s) = &mut view.fields_of().drag else { return };
    let dx = f32::from(ev.position.x) - s.x0;
    let first = !s.moved;
    if first {
        if dx.abs() < 3.0 {
            return;
        }
        s.moved = true;
    }
    let rate = if ev.modifiers.shift {
        10.0
    } else if ev.modifiers.alt {
        0.2
    } else {
        1.0
    };
    let snap = s.snap.max(f32::EPSILON);
    let v = ((s.v0 + dx * s.step * rate) / snap).round() * snap;
    let apply = s.apply.clone();
    if first {
        view.begin_gesture(cx);
    }
    apply(view, v, cx);
}

/// The drag ends; a click (no drag) opens the number for typing.
fn drag_up<V: Host>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let Some(s) = view.fields_of().drag.take() else { return };
    if s.moved {
        view.end_gesture(cx);
    } else {
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |state, cx| {
            state.set_value(if s.snap >= 1.0 { whole(s.v0) } else { shown(s.v0) }, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        let events = cx.subscribe_in(&input, window, |this: &mut V, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => finish(this, true, window, cx),
            _ => {}
        });
        view.fields_of().typing = Some(Typing { key: s.key, input, apply: s.apply, _events: events });
    }
    cx.notify();
}

/// A whole number, without "-0".
fn whole(v: f32) -> String {
    let r = v.round();
    format!("{:.0}", if r == 0.0 { 0.0 } else { r })
}

/// A value as it's typed over: whole when it is, else with up to two decimals.
fn shown(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    if r.fract() == 0.0 { format!("{r:.0}") } else { format!("{r}") }
}

/// Ends typing: the value typed is kept (`commit`), if it's a number.
fn finish<V: Host>(view: &mut V, commit: bool, window: &mut Window, cx: &mut Context<V>) {
    let Some(e) = view.fields_of().typing.take() else { return };
    let typed = e.input.read(cx).value().to_string();
    if commit && let Some(v) = parse(&typed) {
        (e.apply)(view, v, cx);
    }
    if e.input.focus_handle(cx).is_focused(window) {
        view.refocus(window, cx);
    }
    cx.notify();
}
