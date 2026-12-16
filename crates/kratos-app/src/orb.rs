mod glow;
mod reasoning;

use std::cell::RefCell;

use gpui::{
    Bounds, Hsla, IntoElement, Pixels, Styled, Window, canvas, point, px, quad, size,
    transparent_black,
};

use crate::{motion, theme};
use glow::{Glow, Glowing};
use reasoning::{Clock, Dot, Reasoning};

const FAINTEST_DOT: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    Reasoning,
    Working,
    Searching,
}

enum Orb {
    Reasoning(Reasoning),
    Glowing(Glowing),
}

impl Orb {
    fn new(look: Look, side: f32) -> Self {
        match look {
            Look::Reasoning => Self::Reasoning(Reasoning::new(side)),
            Look::Working => Self::Glowing(Glowing::new(Glow::Working, side)),
            Look::Searching => Self::Glowing(Glowing::new(Glow::Searching, side)),
        }
    }

    fn frame(&mut self, time_ms: f64, dots: &mut Vec<Dot>) {
        match self {
            Self::Reasoning(orb) => orb.frame(time_ms, dots),
            Self::Glowing(orb) => orb.frame(time_ms, dots),
        }
    }
}

struct Painter {
    clock: Clock,
    orbs: Vec<((Look, u32), Orb)>,
    dots: Vec<Dot>,
}

thread_local! {
    static PAINTER: RefCell<Option<Painter>> = const { RefCell::new(None) };
}

pub(crate) fn orb(look: Look, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(look, theme::text().into(), bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn paint(look: Look, color: Hsla, bounds: Bounds<Pixels>, window: &mut Window) {
    let now_ms = f64::from(motion::frame(window)) * 1000.;
    let side = f32::from(bounds.size.width);
    PAINTER.with_borrow_mut(|slot| {
        let painter = slot.get_or_insert_with(|| Painter {
            clock: Clock::starting_at(now_ms),
            orbs: Vec::new(),
            dots: Vec::new(),
        });
        let time_ms = painter.clock.tick(now_ms);
        let key = (look, side.to_bits());
        let at = painter
            .orbs
            .iter()
            .position(|(each, _)| *each == key)
            .unwrap_or_else(|| {
                painter.orbs.push((key, Orb::new(look, side)));
                painter.orbs.len() - 1
            });
        painter.orbs[at].1.frame(time_ms, &mut painter.dots);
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
