use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Bounds, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, PathBuilder, Pixels, Point, Render, Rgba, Styled, Window, canvas, div, point,
    px, relative,
};

use crate::{menu, theme};

const SIZE: f32 = 12.;
const STROKE: f32 = 1.75;

fn track() -> Rgba {
    theme::ink(0.16)
}

pub(crate) fn context_ring(used: f32) -> impl IntoElement {
    let used = used.clamp(0., 1.);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(bounds, used, window),
    )
    .size(px(SIZE))
    .flex_none()
}

fn fill(used: f32) -> Rgba {
    if used >= 0.9 {
        theme::coral()
    } else if used >= 0.75 {
        theme::accent()
    } else {
        theme::text_soft()
    }
}

fn paint(bounds: Bounds<Pixels>, used: f32, window: &mut Window) {
    let center = bounds.center();
    let radius = (SIZE - STROKE) / 2.;
    stroke_arc(center, radius, 0., 1., track(), window);
    if used > 0. {
        stroke_arc(center, radius, 0., used, fill(used), window);
    }
}

pub(crate) struct ContextMeter {
    pub(crate) used: Option<f32>,
    open: bool,
}

impl ContextMeter {
    pub(crate) fn new() -> Self {
        Self {
            used: None,
            open: false,
        }
    }
}

impl Render for ContextMeter {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.open;
        let used = self.used.map(|used| used.clamp(0., 1.));
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("context-meter")
                    .debug_selector(|| "context-meter".to_owned())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(self.open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |meter, _, _, cx| {
                            if !open {
                                meter.open = true;
                                cx.notify();
                            }
                        }),
                    )
                    .child(context_ring(used.unwrap_or(0.))),
            )
            .when(self.open, |meter| {
                meter.child(div().absolute().top_0().right_0().child(menu::popover(
                    "context-menu",
                    Anchor::BottomRight,
                    point(px(0.), px(-6.)),
                    248.,
                    cx.listener(|meter, _, _, cx| {
                        meter.open = false;
                        cx.notify();
                    }),
                    [
                        menu::heading("Context window").into_any_element(),
                        used.map_or_else(
                            || not_measured().into_any_element(),
                            |used| breakdown(used).into_any_element(),
                        ),
                    ],
                )))
            })
    }
}

fn not_measured() -> impl IntoElement {
    div()
        .px(px(9.))
        .pb(px(8.))
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(NOT_MEASURED)
}

pub(crate) const NOT_MEASURED: &str = "Measured after the agent's first reply";

fn breakdown(used: f32) -> impl IntoElement {
    let percent = |fraction: f32| format!("{:.0}%", fraction * 100.);
    div()
        .px(px(9.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(20.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fill(used))
                        .child(percent(used)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child("used"),
                ),
        )
        .child(
            div()
                .h(px(4.))
                .rounded_full()
                .bg(track())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(used))
                        .rounded_full()
                        .bg(fill(used)),
                ),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child("Free")
                .child(
                    div()
                        .text_color(theme::text_soft())
                        .child(percent(1. - used)),
                ),
        )
}

fn stroke_arc(
    center: Point<Pixels>,
    radius: f32,
    start: f32,
    end: f32,
    color: Rgba,
    window: &mut Window,
) {
    let mut path = PathBuilder::stroke(px(STROKE));
    let radii = point(px(radius), px(radius));
    let sweep = end - start;
    path.move_to(on_circle(center, radius, start));
    if sweep >= 1. {
        path.arc_to(
            radii,
            px(0.),
            false,
            true,
            on_circle(center, radius, start + 0.5),
        );
        path.arc_to(radii, px(0.), false, true, on_circle(center, radius, start));
    } else {
        path.arc_to(
            radii,
            px(0.),
            sweep > 0.5,
            true,
            on_circle(center, radius, end),
        );
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn on_circle(center: Point<Pixels>, radius: f32, fraction: f32) -> Point<Pixels> {
    let angle = fraction * TAU - FRAC_PI_2;
    point(
        center.x + px(radius * angle.cos()),
        center.y + px(radius * angle.sin()),
    )
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext};

    use super::*;

    #[gpui::test]
    fn clicking_the_ring_while_its_popover_is_open_closes_it(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (meter, cx) = cx.add_window_view(|_, _| ContextMeter::new());
        cx.run_until_parked();
        let ring = cx
            .debug_bounds("context-meter")
            .expect("the ring is drawn")
            .center();
        cx.simulate_click(ring, Modifiers::none());
        assert!(meter.read_with(cx, |meter, _| meter.open));
        cx.simulate_click(ring, Modifiers::none());
        assert!(!meter.read_with(cx, |meter, _| meter.open));
    }

    #[test]
    fn the_fill_turns_amber_at_three_quarters_and_coral_at_nine_tenths() {
        assert_eq!(fill(0.74), theme::text_soft());
        assert_eq!(fill(0.75), theme::accent());
        assert_eq!(fill(0.89), theme::accent());
        assert_eq!(fill(0.9), theme::coral());
    }

    fn close(a: Point<Pixels>, b: (f32, f32)) -> bool {
        (f32::from(a.x) - b.0).abs() < 1e-4 && (f32::from(a.y) - b.1).abs() < 1e-4
    }

    #[test]
    fn the_ring_fills_clockwise_from_the_top() {
        let center = point(px(0.), px(0.));
        assert!(
            close(on_circle(center, 5., 0.), (0., -5.)),
            "starts at the top"
        );
        assert!(
            close(on_circle(center, 5., 0.25), (5., 0.)),
            "a quarter is on the right"
        );
        assert!(
            close(on_circle(center, 5., 0.5), (0., 5.)),
            "half is at the bottom"
        );
        assert!(
            close(on_circle(center, 5., 0.75), (-5., 0.)),
            "three quarters is on the left"
        );
    }
}
