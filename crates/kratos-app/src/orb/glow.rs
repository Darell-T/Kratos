use std::f64::consts::PI;

use super::reasoning::{Dot, Point, SMALLEST_RADIUS, View, dot_scale, ease, hash, sphere};

const RING_LAP_MS: f64 = 1700.;
const RING_RUN_MS: f64 = 1200.;
const RING_SETTLE_MS: f64 = 800.;
const HOP_MS: f64 = 1800.;
const GLIDE: f64 = 0.4;
const LENS: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Glow {
    Working,
    Searching,
}

pub(super) struct Glowing {
    glow: Glow,
    side: f32,
    dot_scale: f64,
    points: Vec<Point>,
}

impl Glowing {
    pub(super) fn new(glow: Glow, side: f32) -> Self {
        Self {
            glow,
            side,
            dot_scale: dot_scale(side),
            points: sphere(side),
        }
    }

    pub(super) fn frame(&self, time_ms: f64, dots: &mut Vec<Dot>) {
        let turn_ms = match self.glow {
            Glow::Working => 3000.,
            Glow::Searching => 13000.,
        };
        let view = View::at(time_ms, turn_ms);
        let lens = lens_at(time_ms);
        let center = f64::from(self.side) / 2.;
        let reach = center * 0.8;
        dots.clear();
        dots.extend(self.points.iter().map(|&point| {
            let seen = view.project(point);
            let depth = (seen[2] + 1.) / 2.;
            let resting = Lit {
                at: seen,
                grow: 1.,
                alpha: ((depth - 0.3) / 0.7).max(0.),
            };
            let Lit { at, grow, alpha } = match self.glow {
                Glow::Working => ring(resting, time_ms),
                Glow::Searching => magnify(resting, lens),
            };
            Dot {
                x: (center + at[0] * reach) as f32,
                y: (center - at[1] * reach) as f32,
                radius: ((0.5 + 1.4 * depth) * self.dot_scale * grow).max(SMALLEST_RADIUS) as f32,
                alpha: alpha as f32,
            }
        }));
    }
}

struct Lit {
    at: Point,
    grow: f64,
    alpha: f64,
}

fn ring(lit: Lit, time_ms: f64) -> Lit {
    let tip = 30_f64.to_radians();
    let roll = 10_f64.to_radians();
    let axis = [-roll.sin() * tip.cos(), roll.cos() * tip.cos(), tip.sin()];
    let into_lap = time_ms % RING_LAP_MS;
    let running = into_lap < RING_RUN_MS;
    let front = 1.3 - 2.6 * ease((into_lap / RING_RUN_MS).min(1.));
    let along = dot(lit.at, axis);
    let glow = if running {
        (-((along - front) / 0.2).powi(2)).exp()
    } else {
        0.
    };
    let hold = if running {
        1.
    } else {
        1. - (1.6 * (into_lap - RING_RUN_MS) / RING_SETTLE_MS).min(1.)
    };
    let pulled = ((along - front) / 0.2).clamp(0., 1.) * hold;
    let squeeze = 1. - 0.08 * pulled;
    Lit {
        at: [lit.at[0] * squeeze, lit.at[1] * squeeze, lit.at[2]],
        grow: (1. + 0.6 * glow) * (1. - 0.15 * pulled),
        alpha: lit.alpha + (1. - lit.alpha) * glow,
    }
}

fn magnify(lit: Lit, lens: Point) -> Lit {
    let length = dot(lit.at, lit.at).sqrt();
    let angle = (dot(lit.at, lens) / length).min(1.).acos();
    let under = if angle < LENS {
        (1. - (angle / LENS).powi(2)).powi(2)
    } else {
        0.
    };
    let [x, y, z] = lit.at;
    let (x, y) = (x * (1. + 0.12 * under), y * (1. + 0.12 * under));
    let dim = lit.alpha * (1. - 0.55 * (1. - under));
    Lit {
        at: [
            x + (x - lens[0]) * 0.35 * under,
            y + (y - lens[1]) * 0.35 * under,
            z,
        ],
        grow: 1. + 0.9 * under,
        alpha: dim + (1. - dim) * under,
    }
}

fn lens_at(time_ms: f64) -> Point {
    let hop = (time_ms / HOP_MS).floor();
    let into = time_ms / HOP_MS - hop;
    let eased = if into < GLIDE {
        (1. - (into / GLIDE * PI).cos()) / 2.
    } else {
        1.
    };
    let [from, to] = [spot(hop), spot(hop + 1.)];
    let mixed: Point = std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * eased);
    let length = dot(mixed, mixed).sqrt();
    mixed.map(|value| value / length)
}

fn spot(hop: f64) -> Point {
    let around = hop * 2.45 + hash(hop) * 1.5;
    let from_front = (15. + 30. * hash(hop + 0.5)).to_radians();
    [
        from_front.sin() * around.cos(),
        from_front.sin() * around.sin(),
        from_front.cos(),
    ]
}

fn dot(a: Point, b: Point) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: f32 = 32.;

    fn brightest(glow: Glow, time_ms: f64) -> f32 {
        let mut dots = Vec::new();
        Glowing::new(glow, SIDE).frame(time_ms, &mut dots);
        assert!(dots.iter().all(|dot| (0.0..=SIDE).contains(&dot.x)));
        dots.iter().map(|dot| dot.alpha).fold(0., f32::max)
    }

    #[test]
    fn a_ring_of_light_runs_down_the_working_orb_then_rests() {
        assert!(brightest(Glow::Working, 600.) > 0.95);
        let resting = brightest(Glow::Working, 1650.);
        assert!(resting < brightest(Glow::Working, 600.));
    }

    #[test]
    fn the_searching_lens_lights_the_dots_under_it_and_moves_on() {
        let lit = |time_ms| {
            let mut dots = Vec::new();
            Glowing::new(Glow::Searching, SIDE).frame(time_ms, &mut dots);
            (0..dots.len()).max_by(|&a, &b| dots[a].alpha.total_cmp(&dots[b].alpha))
        };
        assert!(brightest(Glow::Searching, 900.) > 0.95);
        assert_ne!(lit(900.), lit(900. + HOP_MS));
    }
}
