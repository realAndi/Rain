//! A colour picker: a square for how strong and how bright the colour is, and
//! a slider for its hue. The code of the colour can be typed in a field.

use gpui::{
    BorderStyle, Bounds, Context, CursorStyle, Div, Entity, EventEmitter, HitboxBehavior, Hsla, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, Stateful, Subscription,
    Window, canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, quad, size,
};
use rain_theme::Color;

use crate::{
    field::{Changed, Field},
    settings::{Settings, hsla},
};

const WIDTH: f32 = 300.0;
const SQUARE: f32 = 150.0;
const SLIDER: f32 = 14.0;
const KNOB: f32 = 16.0;

pub enum PickerEvent {
    /// The colour changed, and may be about to change again.
    Moved(Color),
    /// It stays as it is now.
    Settled(Color),
}

/// What can be dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Grip {
    Square,
    Hue,
}

pub struct Picker {
    /// Hue, saturation and brightness, from 0 to 1. A colour alone wouldn't
    /// do: black and greys have no hue, and it would jump while dragging.
    hsv: [f32; 3],
    /// For the code of the colour. Whoever shows the picker places it.
    pub field: Entity<Field>,
    dragged: Option<Grip>,
    _typed: Subscription,
}

impl EventEmitter<PickerEvent> for Picker {}

impl Picker {
    pub fn new(color: Color, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| Field::new("#rrggbb", &color.to_string(), cx));
        let typed = cx.subscribe(&field, |picker, _, _: &Changed, cx| picker.typed(cx));
        Self { hsv: color.hsv(), field, dragged: None, _typed: typed }
    }

    fn color(&self) -> Color {
        Color::from_hsv(self.hsv)
    }

    /// Shows another colour, unless it is the one already there.
    pub fn show(&mut self, color: Color, cx: &mut Context<Self>) {
        if self.dragged.is_none() && color != self.color() {
            self.set_color(color);
            self.show_code(cx);
            cx.notify();
        }
    }

    fn set_color(&mut self, color: Color) {
        let [hue, saturation, brightness] = color.hsv();
        // Greys keep the hue that was there.
        self.hsv = [if saturation > 0.0 { hue } else { self.hsv[0] }, saturation, brightness];
    }

    fn show_code(&self, cx: &mut Context<Self>) {
        let code = self.color().to_string();
        self.field.update(cx, |field, cx| {
            if field.text() != code {
                field.set_text(&code, cx);
            }
        });
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let text = self.field.read(cx).text().trim().to_owned();
        // Three digits may be the start of six.
        if text.trim_start_matches('#').len() != 6 {
            return;
        }
        if let Ok(color) = Color::parse(&text)
            && color != self.color()
        {
            self.set_color(color);
            cx.emit(PickerEvent::Moved(color));
            cx.emit(PickerEvent::Settled(color));
            cx.notify();
        }
    }

    /// Goes to a place in the square or on the slider, given as shares of it.
    fn go(&mut self, grip: Grip, at: Point<f32>, cx: &mut Context<Self>) {
        let at = at.map(|share| share.clamp(0.0, 1.0));
        match grip {
            Grip::Square => self.hsv = [self.hsv[0], at.x, 1.0 - at.y],
            Grip::Hue => self.hsv[0] = at.x,
        }
        self.show_code(cx);
        cx.emit(PickerEvent::Moved(self.color()));
        cx.notify();
    }

    fn key(&mut self, grip: Grip, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let (right, down) = match event.keystroke.key.as_str() {
            "left" => (-1.0, 0.0),
            "right" => (1.0, 0.0),
            "up" => (0.0, -1.0),
            "down" => (0.0, 1.0),
            _ => return,
        };
        let step = if event.keystroke.modifiers.shift { 0.1 } else { 0.02 };
        let [hue, saturation, brightness] = self.hsv;
        let at = match grip {
            Grip::Square => point(saturation + right * step, 1.0 - brightness + down * step),
            // Up is more on a slider.
            Grip::Hue => point(hue + (right - down) * step, 0.0),
        };
        self.go(grip, at, cx);
        cx.emit(PickerEvent::Settled(self.color()));
    }

    /// One of the two parts, with what the mouse does on it.
    fn render_grip(
        &self,
        grip: Grip,
        paint: impl Fn(Bounds<Pixels>, &mut Window) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = hsla(cx.global::<Settings>().ui.accent);
        let picker = cx.entity();
        let face = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                paint(bounds, window);
                let share = move |at: Point<Pixels>| {
                    let inside = inner(grip, bounds);
                    let at = at - inside.origin;
                    point(at.x / inside.size.width, at.y / inside.size.height.max(px(1.0)))
                };
                let (down, moved, up) = (picker.clone(), picker.clone(), picker);
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                        down.update(cx, |picker, cx| {
                            picker.dragged = Some(grip);
                            picker.go(grip, share(event.position), cx);
                        });
                    }
                });
                // Always listening, because a quick tap can be over before the
                // picker is drawn again. The window hears about moves outside.
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && moved.read(cx).dragged == Some(grip) {
                        moved.update(cx, |picker, cx| picker.go(grip, share(event.position), cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && up.read(cx).dragged == Some(grip) {
                        up.update(cx, |picker, cx| {
                            picker.dragged = None;
                            cx.emit(PickerEvent::Settled(picker.color()));
                            cx.notify();
                        });
                    }
                });
            },
        );
        div()
            .id(match grip {
                Grip::Square => "square",
                Grip::Hue => "hue",
            })
            .tab_index(0)
            .role(Role::Slider)
            .p(px(2.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(10.0))
            .cursor(CursorStyle::PointingHand)
            .focus_visible(move |grip| grip.border_color(accent))
            .on_key_down(cx.listener(move |picker, event, _, cx| picker.key(grip, event, cx)))
            .child(face.size_full())
    }
}

/// Where the middle of the knob can be.
fn inner(grip: Grip, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    match grip {
        Grip::Square => bounds,
        Grip::Hue => Bounds::new(
            bounds.origin + point(px(KNOB / 2.0), px(0.0)),
            size(bounds.size.width - px(KNOB), bounds.size.height),
        ),
    }
}

/// A round knob that shows a colour. Its two rings stand out on any other.
fn paint_knob(middle: Point<Pixels>, color: Hsla, window: &mut Window) {
    let mut ring = |across: f32, inside: Hsla, edge: Hsla, width: f32| {
        let bounds = Bounds::centered_at(middle, size(px(across), px(across)));
        window.paint_quad(quad(bounds, px(across / 2.0), inside, px(width), edge, BorderStyle::Solid));
    };
    ring(KNOB + 2.0, gpui::transparent_black(), gpui::black().opacity(0.45), 1.0);
    ring(KNOB, color, gpui::white(), 2.0);
}

fn paint_square([hue, saturation, brightness]: [f32; 3], bounds: Bounds<Pixels>, window: &mut Window) {
    let pure = hsla(Color::from_hsv([hue, 1.0, 1.0]));
    let across = linear_gradient(90.0, linear_color_stop(gpui::white(), 0.0), linear_color_stop(pure, 1.0));
    let clear = gpui::black().opacity(0.0);
    let down = linear_gradient(180.0, linear_color_stop(clear, 0.0), linear_color_stop(gpui::black(), 1.0));
    for shade in [across, down] {
        window.paint_quad(fill(bounds, shade).corner_radii(px(7.0)));
    }
    let at = point(bounds.size.width * saturation, bounds.size.height * (1.0 - brightness));
    paint_knob(bounds.origin + at, hsla(Color::from_hsv([hue, saturation, brightness])), window);
}

fn paint_hues(hue: f32, bounds: Bounds<Pixels>, window: &mut Window) {
    const STEPS: usize = 6;
    let track = inner(Grip::Hue, bounds);
    let color = |step: usize| hsla(Color::from_hsv([step as f32 / STEPS as f32, 1.0, 1.0]));
    // Rounded ends, as wide as the knob needs.
    window.paint_quad(fill(bounds, color(0)).corner_radii(bounds.size.height / 2.0));
    for step in 0..STEPS {
        // On whole points, so that no gaps show between them.
        let edge = |step: usize| (track.left() + track.size.width * (step as f32 / STEPS as f32)).round();
        let piece =
            Bounds::from_corners(point(edge(step), bounds.top()), point(edge(step + 1), bounds.bottom()));
        let from = linear_color_stop(color(step), 0.0);
        let to = linear_color_stop(color(step + 1), 1.0);
        window.paint_quad(fill(piece, linear_gradient(90.0, from, to)));
    }
    let middle = point(track.left() + track.size.width * hue, bounds.center().y);
    paint_knob(middle, hsla(Color::from_hsv([hue, 1.0, 1.0])), window);
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hsv @ [hue, saturation, brightness] = self.hsv;
        let percent = |share: f32| format!("{:.0}%", share * 100.0);
        let square = self
            .render_grip(Grip::Square, move |bounds, window| paint_square(hsv, bounds, window), cx)
            .aria_label("Saturation and brightness")
            .aria_value(format!("{}, {}", percent(saturation), percent(brightness)))
            .h(px(SQUARE));
        let hues = self
            .render_grip(Grip::Hue, move |bounds, window| paint_hues(hue, bounds, window), cx)
            .aria_label("Hue")
            .aria_value(format!("{:.0}°", hue * 360.0))
            .h(px(SLIDER + 6.0));
        div().w(px(WIDTH)).max_w_full().flex().flex_col().gap(px(8.0)).child(square).child(hues)
    }
}
