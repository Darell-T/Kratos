use std::cell::RefCell;

use gpui::{
    Bounds, Hsla, IntoElement, Pixels, Rgba, Styled, Window, canvas, point, px, quad, size,
    transparent_black,
};
use thinking_orbs::{Frame, OrbSize, OrbState, draw_mode_into, resolve_preset};

use crate::motion;

const DESIGN_SIDE: f32 = 20.;
const SMALLEST_DOT: f32 = 0.3;
const FAINTEST_DOT: f32 = 0.02;

thread_local! {
    static DOTS: RefCell<Frame> = RefCell::new(Frame::new());
}

pub(crate) fn solving_orb(color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(color.into(), bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn paint(color: Hsla, bounds: Bounds<Pixels>, window: &mut Window) {
    let preset = resolve_preset(OrbState::Solving, OrbSize::Inline);
    let time = motion::frame(window) * preset.speed;
    let scale = f32::from(bounds.size.width) / DESIGN_SIDE;
    let smallest = preset.opts.r_min.unwrap_or(SMALLEST_DOT);
    DOTS.with_borrow_mut(|frame| {
        draw_mode_into(preset.mode, DESIGN_SIDE, time, &preset.opts, frame);
        window.paint_layer(bounds, |window| {
            for dot in frame.dots.iter().filter(|dot| dot.a >= FAINTEST_DOT) {
                let radius = dot.r.max(smallest) * scale.max(1.);
                let at =
                    bounds.origin + point(px(dot.x * scale - radius), px(dot.y * scale - radius));
                window.paint_quad(quad(
                    Bounds::new(at, size(px(radius * 2.), px(radius * 2.))),
                    px(radius),
                    lit(color, dot.white, dot.a),
                    px(0.),
                    transparent_black(),
                    Default::default(),
                ));
            }
        });
    });
}

fn lit(color: Hsla, faded: f32, alpha: f32) -> Hsla {
    const DARKEST: f32 = 0.08;
    const LIFT_TOWARD_WHITE: f32 = 0.3;
    let brightest = color.l + (1. - color.l) * LIFT_TOWARD_WHITE;
    let light = 1. - faded.clamp(0., 1.);
    Hsla {
        l: DARKEST + (brightest - DARKEST) * light,
        a: alpha.clamp(0., 1.) * color.a,
        ..color
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_solving_orb_moves_and_stays_inside_its_square() {
        let preset = resolve_preset(OrbState::Solving, OrbSize::Inline);
        let mut early = Frame::new();
        let mut later = Frame::new();
        draw_mode_into(preset.mode, DESIGN_SIDE, 1., &preset.opts, &mut early);
        draw_mode_into(preset.mode, DESIGN_SIDE, 1.5, &preset.opts, &mut later);
        assert!(!early.dots.is_empty());
        let places = |frame: &Frame| -> Vec<(f32, f32)> {
            frame.dots.iter().map(|dot| (dot.x, dot.y)).collect()
        };
        assert_ne!(places(&early), places(&later));
        let inside = -1.0..=DESIGN_SIDE + 1.;
        assert!(
            early
                .dots
                .iter()
                .all(|dot| inside.contains(&dot.x) && inside.contains(&dot.y))
        );
    }

    #[test]
    fn a_lit_dot_is_a_lighter_shade_of_the_color_and_a_faded_one_darkens() {
        let claude: Hsla = crate::theme::claude_brand().into();
        let bright = lit(claude, 0., 1.);
        assert!(bright.l > claude.l && bright.l < 0.85);
        assert_eq!((bright.h, bright.s), (claude.h, claude.s));
        assert!(lit(claude, 1., 1.).l < 0.1);
        assert_eq!(lit(claude, 0., 0.5).a, 0.5);
    }
}
