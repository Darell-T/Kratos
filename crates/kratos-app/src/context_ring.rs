//! The ring in the model picker that shows how much of the model's context the thread has used.

use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    Bounds, IntoElement, PathBuilder, Pixels, Point, Styled, Window, canvas, point, px, rgba,
};

use crate::theme;

const SIZE: f32 = 12.;
const STROKE: f32 = 1.75;

/// A ring that fills clockwise from the top as `used` (0 to 1) grows, over a faint full track.
pub(crate) fn context_ring(used: f32) -> impl IntoElement {
    let used = used.clamp(0., 1.);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(bounds, used, window),
    )
    .size(px(SIZE))
    .flex_none()
}

fn paint(bounds: Bounds<Pixels>, used: f32, window: &mut Window) {
    let center = bounds.center();
    let radius = (SIZE - STROKE) / 2.;
    stroke_arc(center, radius, 1., rgba(0xFFFFFF29), window);
    if used > 0. {
        stroke_arc(center, radius, used, theme::text_soft(), window);
    }
}

/// Strokes the part `fraction` of a circle, clockwise from the top. A whole circle is two half arcs, since one arc
/// cannot end where it starts.
fn stroke_arc(
    center: Point<Pixels>,
    radius: f32,
    fraction: f32,
    color: gpui::Rgba,
    window: &mut Window,
) {
    let mut path = PathBuilder::stroke(px(STROKE));
    let radii = point(px(radius), px(radius));
    path.move_to(on_circle(center, radius, 0.));
    if fraction >= 1. {
        path.arc_to(radii, px(0.), false, true, on_circle(center, radius, 0.5));
        path.arc_to(radii, px(0.), false, true, on_circle(center, radius, 1.));
    } else {
        path.arc_to(
            radii,
            px(0.),
            fraction > 0.5,
            true,
            on_circle(center, radius, fraction),
        );
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// The point `fraction` of the way around a circle, clockwise from the top (screen y grows downward).
fn on_circle(center: Point<Pixels>, radius: f32, fraction: f32) -> Point<Pixels> {
    let angle = fraction * TAU - FRAC_PI_2;
    point(
        center.x + px(radius * angle.cos()),
        center.y + px(radius * angle.sin()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
