use std::f64::consts::{PI, TAU};

const TURN_MS: f64 = 6500.;
const TILT_DEGREES: f64 = 20.;
const DOTS_PER_PX: f64 = 4.;
const FEWEST_DOTS: usize = 8;
const DOT_SIZE: f64 = 1.5;
pub(super) const SMALLEST_RADIUS: f64 = 0.45;
const HOP_MS: f64 = 220.;
const TAIL: usize = 5;
const REACH: usize = 24;
const REMEMBERED: usize = 16;
const AVOIDED: usize = 8;
const WANDER: f64 = 0.35;
const LONGEST_GAP_MS: f64 = 100.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Dot {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) radius: f32,
    pub(super) alpha: f32,
}

pub(super) struct Clock {
    elapsed_ms: f64,
    last_ms: f64,
}

impl Clock {
    pub(super) fn starting_at(now_ms: f64) -> Self {
        Self {
            elapsed_ms: 0.,
            last_ms: now_ms,
        }
    }

    pub(super) fn tick(&mut self, now_ms: f64) -> f64 {
        if now_ms > self.last_ms {
            self.elapsed_ms += (now_ms - self.last_ms).min(LONGEST_GAP_MS);
            self.last_ms = now_ms;
        }
        self.elapsed_ms
    }
}

pub(super) type Point = [f64; 3];

pub(super) struct View {
    sin_yaw: f64,
    cos_yaw: f64,
    sin_tilt: f64,
    cos_tilt: f64,
}

impl View {
    pub(super) fn at(time_ms: f64, turn_ms: f64) -> Self {
        let yaw = time_ms / turn_ms * TAU;
        let tilt = TILT_DEGREES.to_radians();
        Self {
            sin_yaw: yaw.sin(),
            cos_yaw: yaw.cos(),
            sin_tilt: tilt.sin(),
            cos_tilt: tilt.cos(),
        }
    }

    pub(super) fn project(&self, [x, y, z]: Point) -> Point {
        let turned_z = -x * self.sin_yaw + z * self.cos_yaw;
        [
            x * self.cos_yaw + z * self.sin_yaw,
            y * self.cos_tilt - turned_z * self.sin_tilt,
            y * self.sin_tilt + turned_z * self.cos_tilt,
        ]
    }

    fn facing(&self, point: Point) -> f64 {
        self.project(point)[2]
    }
}

pub(super) struct Reasoning {
    side: f32,
    dot_scale: f64,
    points: Vec<Point>,
    neighbors: Vec<Vec<usize>>,
    walk: Vec<usize>,
    hops: i64,
}

impl Reasoning {
    pub(super) fn new(side: f32) -> Self {
        let points = sphere(side);
        let neighbors = (0..points.len()).map(|i| nearest(&points, i)).collect();
        Self {
            side,
            dot_scale: dot_scale(side),
            points,
            neighbors,
            walk: Vec::with_capacity(REMEMBERED + 1),
            hops: 0,
        }
    }

    pub(super) fn frame(&mut self, time_ms: f64, dots: &mut Vec<Dot>) {
        let view = View::at(time_ms, TURN_MS);
        let step = time_ms / HOP_MS;
        self.advance(step.floor() as i64, &view);
        let sparks = self.sparks(step.fract());
        let center = f64::from(self.side) / 2.;
        let reach = center * 0.8;
        dots.clear();
        dots.extend(self.points.iter().enumerate().map(|(index, &point)| {
            let [x, y, z] = view.project(point);
            let depth = (z + 1.) / 2.;
            let spark = sparks
                .iter()
                .find(|(lit, _)| *lit == index)
                .map_or(0., |&(_, spark)| spark);
            let base = ((depth - 0.3) / 0.7).max(0.) * 0.5;
            Dot {
                x: (center + x * reach) as f32,
                y: (center - y * reach) as f32,
                radius: ((0.5 + 1.4 * depth) * self.dot_scale * (1. + 0.8 * spark))
                    .max(SMALLEST_RADIUS) as f32,
                alpha: (base + (1. - base) * spark) as f32,
            }
        }));
    }

    fn advance(&mut self, hop: i64, view: &View) {
        if self.walk.is_empty() {
            let front = (0..self.points.len())
                .max_by(|&a, &b| {
                    view.facing(self.points[a])
                        .total_cmp(&view.facing(self.points[b]))
                })
                .unwrap_or_default();
            self.walk.push(front);
        }
        self.hops = self.hops.max(hop - REMEMBERED as i64);
        while self.hops < hop {
            self.hop(view);
            self.hops += 1;
        }
    }

    fn hop(&mut self, view: &View) {
        let Some(&from) = self.walk.last() else {
            return;
        };
        let recent = &self.walk[self.walk.len().saturating_sub(AVOIDED)..];
        let next = self.neighbors[from]
            .iter()
            .enumerate()
            .filter(|(_, neighbor)| !recent.contains(neighbor))
            .map(|(rank, &neighbor)| {
                let chance = hash((self.hops * 31) as f64 + rank as f64);
                (
                    neighbor,
                    view.facing(self.points[neighbor]) + WANDER * chance,
                )
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(self.neighbors[from][0], |(neighbor, _)| neighbor);
        self.walk.push(next);
        if self.walk.len() > REMEMBERED {
            self.walk.remove(0);
        }
    }

    fn sparks(&self, into_hop: f64) -> Vec<(usize, f64)> {
        self.walk
            .iter()
            .rev()
            .take(TAIL)
            .enumerate()
            .map(|(age, &index)| {
                let spark = if age == 0 {
                    ease((into_hop * 2.).min(1.))
                } else {
                    1. - ((age - 1) as f64 + into_hop) / TAIL as f64
                };
                (index, spark)
            })
            .collect()
    }
}

pub(super) fn dot_scale(side: f32) -> f64 {
    (f64::from(side) / 64.).powf(0.6) * 0.72 * DOT_SIZE
}

pub(super) fn sphere(side: f32) -> Vec<Point> {
    let count = ((f64::from(side) * DOTS_PER_PX).round() as usize).max(FEWEST_DOTS);
    let golden = PI * (3. - 5_f64.sqrt());
    (0..count)
        .map(|i| {
            let y = 1. - 2. * (i as f64 + 0.5) / count as f64;
            let ring = (1. - y * y).sqrt();
            let angle = i as f64 * golden;
            [ring * angle.cos(), y, ring * angle.sin()]
        })
        .collect()
}

fn nearest(points: &[Point], of: usize) -> Vec<usize> {
    let distance = |other: usize| {
        points[of]
            .iter()
            .zip(points[other])
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f64>()
    };
    let mut others: Vec<usize> = (0..points.len()).filter(|&i| i != of).collect();
    others.sort_by(|&a, &b| distance(a).total_cmp(&distance(b)));
    others.truncate(REACH);
    others
}

pub(super) fn hash(n: f64) -> f64 {
    let s = (n * 127.1).sin() * 43758.5453;
    s - s.floor()
}

pub(super) fn ease(x: f64) -> f64 {
    (1. - (PI * x).cos()) / 2.
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: f32 = 20.;

    fn frame_at(orb: &mut Reasoning, time_ms: f64) -> Vec<Dot> {
        let mut dots = Vec::new();
        orb.frame(time_ms, &mut dots);
        dots
    }

    #[test]
    fn the_orb_turns_and_stays_inside_its_square() {
        let mut orb = Reasoning::new(SIDE);
        let first = frame_at(&mut orb, 0.);
        let later = frame_at(&mut orb, 500.);
        assert_eq!(first.len(), 80);
        assert_ne!(first, later);
        let inside = 0.0..=SIDE;
        assert!(
            first
                .iter()
                .chain(&later)
                .all(|dot| inside.contains(&dot.x) && inside.contains(&dot.y))
        );
    }

    #[test]
    fn a_short_trail_of_lit_dots_wanders_while_the_rest_stay_dim() {
        let mut orb = Reasoning::new(SIDE);
        let mut brightest = Vec::new();
        for frame in 0..180 {
            let dots = frame_at(&mut orb, f64::from(frame) * 16.);
            let lit = dots.iter().filter(|dot| dot.alpha > 0.5).count();
            assert!(lit <= TAIL, "{lit} dots lit at frame {frame}");
            let top = (0..dots.len()).max_by(|&a, &b| dots[a].alpha.total_cmp(&dots[b].alpha));
            brightest.push(top);
        }
        brightest.dedup();
        assert!(brightest.len() > 5, "the trail stayed on {brightest:?}");
    }

    #[test]
    fn a_long_jump_in_time_keeps_only_the_recent_walk() {
        let mut orb = Reasoning::new(SIDE);
        frame_at(&mut orb, 0.);
        let dots = frame_at(&mut orb, 3_600_000.);
        assert_eq!(orb.walk.len(), REMEMBERED);
        assert!(dots.iter().all(|dot| dot.alpha.is_finite()));
    }

    #[test]
    fn the_clock_carries_on_after_a_pause_instead_of_jumping() {
        let mut clock = Clock::starting_at(1000.);
        assert_eq!(clock.tick(1016.), 16.);
        assert_eq!(clock.tick(6016.), 116.);
        assert_eq!(clock.tick(6000.), 116.);
    }
}
