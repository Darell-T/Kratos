mod reasoning;

use std::cell::RefCell;

use gpui::{
    Bounds, Hsla, IntoElement, Pixels, Rgba, Styled, Window, canvas, point, px, quad, size,
    transparent_black,
};

use crate::motion;
use reasoning::{Clock, Dot, Reasoning};

const FAINTEST_DOT: f32 = 0.01;

struct Painter {
    clock: Clock,
    orb: Reasoning,
    dots: Vec<Dot>,
}

thread_local! {
    static PAINTER: RefCell<Option<Painter>> = const { RefCell::new(None) };
}

pub(crate) fn reasoning_orb(color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(color.into(), bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn paint(color: Hsla, bounds: Bounds<Pixels>, window: &mut Window) {
    let now_ms = f64::from(motion::frame(window)) * 1000.;
    let side = f32::from(bounds.size.width);
    PAINTER.with_borrow_mut(|slot| {
        if !slot
            .as_ref()
            .is_some_and(|painter| painter.orb.is_sized(side))
        {
            *slot = Some(Painter {
                clock: Clock::starting_at(now_ms),
                orb: Reasoning::new(side),
                dots: Vec::new(),
            });
        }
        let Some(painter) = slot.as_mut() else {
            return;
        };
        let time_ms = painter.clock.tick(now_ms);
        painter.orb.frame(time_ms, &mut painter.dots);
        window.paint_layer(bounds, |window| {
            for dot in painter.dots.iter().filter(|dot| dot.alpha >= FAINTEST_DOT) {
                let at = bounds.origin + point(px(dot.x - dot.radius), px(dot.y - dot.radius));
                window.paint_quad(quad(
                    Bounds::new(at, size(px(dot.radius * 2.), px(dot.radius * 2.))),
                    px(dot.radius),
                    Hsla {
                        a: color.a * dot.alpha,
                        ..color
                    },
                    px(0.),
                    transparent_black(),
                    Default::default(),
                ));
            }
        });
    });
}
