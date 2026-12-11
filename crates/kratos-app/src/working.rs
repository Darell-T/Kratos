use std::{
    f32::consts::{PI, TAU},
    hash::BuildHasher,
    sync::OnceLock,
    time::Duration,
};

use gpui::{
    Animation, AnimationExt, App, Bounds, Div, ElementId, IntoElement, ParentElement, PathBuilder,
    Pixels, Point, Rgba, SharedString, Styled, Svg, TextAlign, TextRun, Transformation, Window,
    canvas, div, fill, point, px, size, transparent_black,
};

use crate::{motion, theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Atom,
    Mori,
    MoriDrawn,
    Infinity,
    Ring,
    Trefoil,
}

const SHEEN: f32 = 1.8;
const SHEEN_SWEEP: f32 = 0.6;
const SHEEN_DIM: f32 = 0.5;
const SHEEN_LAYERS: [(f32, f32); 4] = [(0.34, 0.2), (0.24, 0.35), (0.15, 0.6), (0.07, 1.)];
const BREATH: f32 = 1.4;
const CYCLE: f32 = 2.4;
const REACH: f32 = 0.4;
const TAIL_WIDTH: f32 = 0.072;
const HEAD: f32 = 0.05;
const GLOW: f32 = 0.085;
const GLOW_ALPHA: f32 = 0.13;
const OUTLINE_ALPHA: f32 = 0.28;
const TAIL_FLOOR: f32 = 1.3;
const HEAD_FLOOR: f32 = 1.3;
const GLOW_FLOOR: f32 = 2.4;
const TAIL_PIECES: usize = 18;
const SWEEP: f32 = 2.;
const BAND: f32 = 3.;

impl Mark {
    const ALL: [Self; 6] = [
        Self::Atom,
        Self::Mori,
        Self::MoriDrawn,
        Self::Infinity,
        Self::Ring,
        Self::Trefoil,
    ];

    pub(crate) fn random(key: impl std::hash::Hash) -> Self {
        static SALT: OnceLock<std::collections::hash_map::RandomState> = OnceLock::new();
        let hash = SALT.get_or_init(Default::default).hash_one(key);
        Self::ALL[(hash % Self::ALL.len() as u64) as usize]
    }

    fn comets(self) -> usize {
        match self {
            Self::Atom => 3,
            Self::Mori | Self::Ring => 2,
            Self::Infinity | Self::Trefoil => 1,
            Self::MoriDrawn => 0,
        }
    }

    fn tail(self) -> f32 {
        match self {
            Self::Atom | Self::Mori => 0.32,
            Self::Ring => 0.38,
            Self::Infinity => 0.55,
            Self::Trefoil => 0.6,
            Self::MoriDrawn => 0.,
        }
    }

    fn head(self, index: usize, time: f32) -> (f32, f32) {
        match self {
            Self::Atom => orbit(index, surge(time / 1.2 + index as f32 / 6.)),
            Self::Mori => mirrored(mori_half(there_and_back(time)), index == 1),
            Self::Ring => {
                let sway = 0.05 * (TAU * time / 1.2).sin();
                let sway = if index == 0 { sway } else { 0.5 - sway };
                ring(time / 1.2 + sway)
            }
            Self::Infinity => infinity(surge(time / CYCLE)),
            Self::Trefoil => trefoil(surge(time / CYCLE)),
            Self::MoriDrawn => (0., 0.),
        }
    }
}

pub(crate) fn sheen(
    icon: impl Fn() -> Svg + 'static,
    side: f32,
    id: impl Into<ElementId>,
) -> impl IntoElement {
    div().relative().size(px(side)).flex_none().with_animation(
        id,
        Animation::new(Duration::from_secs_f32(SHEEN)).repeat(),
        move |sheen, cycle| {
            let reach = 1. + SHEEN_LAYERS[0].0 * 2.;
            let middle = (ease(cycle / SHEEN_SWEEP) * reach - SHEEN_LAYERS[0].0) * side;
            sheen
                .child(icon().absolute().opacity(SHEEN_DIM))
                .children(SHEEN_LAYERS.iter().map(|&(half, strength)| {
                    let left = middle - half * side;
                    div()
                        .absolute()
                        .top_0()
                        .left(px(left))
                        .w(px(half * side * 2.))
                        .h(px(side))
                        .overflow_hidden()
                        .child(icon().absolute().top_0().left(px(-left)).opacity(strength))
                }))
        },
    )
}

pub(crate) fn breathing(icon: Svg, id: impl Into<ElementId>) -> impl IntoElement {
    icon.with_animation(
        id,
        Animation::new(Duration::from_secs_f32(BREATH)).repeat(),
        |icon, cycle| {
            let full = 0.5 + 0.5 * (TAU * cycle).cos();
            icon.opacity(0.3 + 0.7 * full)
                .with_transformation(Transformation::scale(size(
                    0.82 + 0.18 * full,
                    0.82 + 0.18 * full,
                )))
        },
    )
}

pub(crate) fn working(mark: Mark, color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint_mark(mark, color, bounds, window),
    )
    .size(px(side))
    .flex_none()
}

const GRID_LAP: f32 = 0.8;
const GRID_TRAIL: f32 = 4.8;
const GRID_FLOOR: f32 = 0.2;
const GRID_DOT: f32 = 0.42;
const GRID_RING: [(usize, usize); 8] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (2, 1),
    (2, 2),
    (1, 2),
    (0, 2),
    (0, 1),
];

pub(crate) fn grid(color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint_grid(color, bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn grid_glow(time: f32, index: usize) -> f32 {
    let laps = GRID_RING.len() as f32;
    let head = (time / GRID_LAP).rem_euclid(1.) * laps;
    let behind = (head - index as f32).rem_euclid(laps);
    GRID_FLOOR + (1. - GRID_FLOOR) * (1. - behind / GRID_TRAIL).max(0.)
}

fn paint_grid(color: Rgba, bounds: Bounds<Pixels>, window: &mut Window) {
    let time = motion::frame(window);
    let cell = f32::from(bounds.size.width) / 3.;
    let dot = cell * GRID_DOT;
    let mut paint = |(column, row): (usize, usize), glow: f32| {
        let corner = point(
            px(cell * (column as f32 + 0.5) - dot / 2.),
            px(cell * (row as f32 + 0.5) - dot / 2.),
        );
        let tint = Rgba {
            a: color.a * glow,
            ..color
        };
        window.paint_quad(
            fill(
                Bounds::new(bounds.origin + corner, size(px(dot), px(dot))),
                tint,
            )
            .corner_radii(px(dot * 0.25)),
        );
    };
    paint((1, 1), GRID_FLOOR);
    for (index, &at) in GRID_RING.iter().enumerate() {
        paint(at, grid_glow(time, index));
    }
}

fn surge(share: f32) -> f32 {
    share + 0.07 * (TAU * share).sin()
}

fn there_and_back(time: f32) -> f32 {
    let half = CYCLE / 2.;
    let at = time.rem_euclid(CYCLE);
    ease(if at < half { at / half } else { 2. - at / half })
}

fn ease(share: f32) -> f32 {
    0.5 - 0.5 * (PI * share.clamp(0., 1.)).cos()
}

fn orbit(index: usize, share: f32) -> (f32, f32) {
    let tilt = index as f32 * PI / 3.;
    let (along, across) = ((share * TAU).cos(), (share * TAU).sin() * 0.34);
    (
        along * tilt.cos() - across * tilt.sin(),
        along * tilt.sin() + across * tilt.cos(),
    )
}

fn ring(share: f32) -> (f32, f32) {
    let angle = share * TAU - PI / 2.;
    (angle.cos() * 0.82, angle.sin() * 0.82)
}

fn infinity(share: f32) -> (f32, f32) {
    let angle = share * TAU;
    let squash = 1. + angle.sin().powi(2);
    (
        angle.cos() / squash,
        angle.sin() * angle.cos() / squash * 1.25,
    )
}

fn trefoil(share: f32) -> (f32, f32) {
    let angle = share * TAU;
    let reach = (3. * angle).cos();
    (reach * angle.cos(), reach * angle.sin())
}

fn mirrored((x, y): (f32, f32), flip: bool) -> (f32, f32) {
    (if flip { -x } else { x }, y)
}

fn mori_whole(share: f32) -> (f32, f32) {
    if share < 0.5 {
        mirrored(mori_half(1. - share * 2.), true)
    } else {
        mori_half(share * 2. - 1.)
    }
}

fn mori_half(share: f32) -> (f32, f32) {
    static PATH: OnceLock<Vec<(f32, f32)>> = OnceLock::new();
    let path = PATH.get_or_init(mori_path);
    let at = share.clamp(0., 1.) * (path.len() - 1) as f32;
    let (before, after) = (path[at.floor() as usize], path[at.ceil() as usize]);
    let part = at.fract();
    (
        before.0 + (after.0 - before.0) * part,
        before.1 + (after.1 - before.1) * part,
    )
}

fn mori_path() -> Vec<(f32, f32)> {
    let bowl = (0..=60).map(|step| {
        let angle = PI / 2. - PI / 2. * step as f32 / 60.;
        (100. + 56. * angle.cos(), 96. + 40. * angle.sin())
    });
    let curl = [
        ((156., 96.), (160., 66.), (134., 64.)),
        ((134., 64.), (116., 64.), (118., 82.)),
        ((118., 82.), (120., 94.), (132., 90.)),
    ]
    .into_iter()
    .flat_map(|(from, bend, to)| {
        (1..=40).map(move |step| curve(from, bend, to, step as f32 / 40.))
    });
    let drawn: Vec<(f32, f32)> = bowl
        .chain(curl)
        .map(|(x, y)| ((x - 100.) / 62., (y - 99.) / 62.))
        .collect();
    evenly(&drawn, 240)
}

fn curve(from: (f32, f32), bend: (f32, f32), to: (f32, f32), share: f32) -> (f32, f32) {
    let rest = 1. - share;
    let mix = |a: f32, b: f32, c: f32| rest * rest * a + 2. * rest * share * b + share * share * c;
    (mix(from.0, bend.0, to.0), mix(from.1, bend.1, to.1))
}

fn evenly(points: &[(f32, f32)], count: usize) -> Vec<(f32, f32)> {
    let lengths: Vec<f32> = std::iter::once(0.)
        .chain(points.windows(2).scan(0., |total, pair| {
            *total += (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
            Some(*total)
        }))
        .collect();
    let total = lengths[lengths.len() - 1];
    (0..=count)
        .map(|step| {
            let wanted = total * step as f32 / count as f32;
            let after = lengths
                .partition_point(|&length| length < wanted)
                .clamp(1, points.len() - 1);
            let (from, to) = (points[after - 1], points[after]);
            let gap = (lengths[after] - lengths[after - 1]).max(f32::EPSILON);
            let part = (wanted - lengths[after - 1]) / gap;
            (
                from.0 + (to.0 - from.0) * part,
                from.1 + (to.1 - from.1) * part,
            )
        })
        .collect()
}

struct Canvas {
    middle: Point<Pixels>,
    side: f32,
    color: Rgba,
}

impl Canvas {
    fn at(&self, (x, y): (f32, f32)) -> Point<Pixels> {
        self.middle + point(px(x * REACH * self.side), px(y * REACH * self.side))
    }

    fn faded(&self, share: f32) -> Rgba {
        Rgba {
            a: self.color.a * share,
            ..self.color
        }
    }

    fn span(&self, share: f32, floor: f32) -> Pixels {
        px((share * self.side).max(floor))
    }

    fn dot(&self, middle: Point<Pixels>, radius: Pixels, color: Rgba, window: &mut Window) {
        window.paint_quad(
            fill(
                Bounds::new(
                    middle - point(radius, radius),
                    size(radius * 2., radius * 2.),
                ),
                color,
            )
            .corner_radii(radius),
        );
    }

    fn line(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        width: Pixels,
        color: Rgba,
        window: &mut Window,
    ) {
        let mut line = PathBuilder::stroke(width);
        line.move_to(self.at(from));
        line.line_to(self.at(to));
        if let Ok(path) = line.build() {
            window.paint_path(path, color);
        }
    }

    fn head(&self, at: (f32, f32), window: &mut Window) {
        let (glow, head) = (self.span(GLOW, GLOW_FLOOR), self.span(HEAD, HEAD_FLOOR));
        self.dot(self.at(at), glow, self.faded(GLOW_ALPHA), window);
        self.dot(self.at(at), head, self.color, window);
    }
}

fn paint_mark(mark: Mark, color: Rgba, bounds: Bounds<Pixels>, window: &mut Window) {
    let time = motion::frame(window);
    let canvas = Canvas {
        middle: bounds.center(),
        side: f32::from(bounds.size.width),
        color,
    };
    match mark {
        Mark::Atom => {
            let pulse = 1. + 0.12 * (TAU * time / 1.2).sin();
            let nucleus = canvas.span(0.045, HEAD_FLOOR * 0.8) * pulse;
            canvas.dot(canvas.middle, nucleus, canvas.faded(0.9), window);
        }
        Mark::Mori => paint_outline(&canvas, window),
        Mark::MoriDrawn => paint_drawn(&canvas, time, window),
        _ => {}
    }
    for index in 0..mark.comets() {
        paint_comet(
            &canvas,
            |at| mark.head(index, at),
            (time, mark.tail()),
            window,
        );
    }
}

fn paint_comet(
    canvas: &Canvas,
    head: impl Fn(f32) -> (f32, f32),
    (time, tail): (f32, f32),
    window: &mut Window,
) {
    for piece in (0..TAIL_PIECES).rev() {
        let back = |piece: usize| time - tail * piece as f32 / TAIL_PIECES as f32;
        let fresh = 1. - piece as f32 / TAIL_PIECES as f32;
        let width = canvas.span(TAIL_WIDTH, TAIL_FLOOR) * (0.15 + 0.85 * fresh);
        canvas.line(
            head(back(piece + 1)),
            head(back(piece)),
            width,
            canvas.faded(fresh),
            window,
        );
    }
    canvas.head(head(time), window);
}

fn paint_outline(canvas: &Canvas, window: &mut Window) {
    let pieces = 48;
    let width = canvas.span(TAIL_WIDTH * 0.8, TAIL_FLOOR * 0.8);
    for piece in 0..pieces {
        let along = |piece: usize| piece as f32 / pieces as f32;
        canvas.line(
            mori_whole(along(piece)),
            mori_whole(along(piece + 1)),
            width,
            canvas.faded(OUTLINE_ALPHA),
            window,
        );
    }
}

fn paint_drawn(canvas: &Canvas, time: f32, window: &mut Window) {
    let at = time.rem_euclid(CYCLE);
    let written = ease(at / 1.4);
    let rubbed = ease((at - 1.) / 1.4);
    let pieces = 48;
    for piece in 0..pieces {
        let along = |piece: usize| rubbed + (written - rubbed) * piece as f32 / pieces as f32;
        let fresh = 0.35 + 0.65 * (piece + 1) as f32 / pieces as f32;
        canvas.line(
            mori_whole(along(piece)),
            mori_whole(along(piece + 1)),
            canvas.span(TAIL_WIDTH, TAIL_FLOOR),
            canvas.faded(fresh),
            window,
        );
    }
    if written > rubbed {
        canvas.head(mori_whole(written), window);
    }
}

pub(crate) fn shimmer(words: impl Into<SharedString>, color: Rgba) -> Div {
    let words = words.into();
    let painted = words.clone();
    div()
        .relative()
        .text_color(transparent_black())
        .child(words)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| paint_shimmer(&painted, color, bounds, window, cx),
            )
            .absolute()
            .inset_0(),
        )
}

fn paint_shimmer(
    words: &SharedString,
    color: Rgba,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let time = motion::frame(window);
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let letters = words.chars().count();
    let runs: Vec<TextRun> = words
        .chars()
        .enumerate()
        .map(|(index, letter)| TextRun {
            len: letter.len_utf8(),
            font: style.font(),
            color: blend(theme::text_muted(), color, glow(index, letters, time)).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        })
        .collect();
    let line = window
        .text_system()
        .shape_line(words.clone(), size, &runs, None);
    line.paint(
        bounds.origin,
        bounds.size.height,
        TextAlign::Left,
        None,
        window,
        cx,
    )
    .ok();
}

fn glow(index: usize, letters: usize, time: f32) -> f32 {
    let travel = letters as f32 + BAND * 2.;
    let middle = time.rem_euclid(SWEEP) / SWEEP * travel - BAND;
    let away = (index as f32 - middle) / BAND;
    (-away * away).exp()
}

fn blend(from: Rgba, to: Rgba, share: f32) -> Rgba {
    let mix = |a: f32, b: f32| a + (b - a) * share;
    Rgba {
        r: mix(from.r, to.r),
        g: mix(from.g, to.g),
        b: mix(from.b, to.b),
        a: mix(from.a, to.a),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_grid_lights_one_dot_fully_and_fades_the_trail_behind_it() {
        let time = GRID_LAP * 3. / 8.;
        let glows: Vec<f32> = (0..GRID_RING.len()).map(|at| grid_glow(time, at)).collect();
        assert!(
            (glows[3] - 1.).abs() < 1e-4,
            "the head dot is fully lit: {glows:?}"
        );
        assert!(
            glows[2] < glows[3] && glows[1] < glows[2],
            "the trail fades: {glows:?}"
        );
        assert!(
            (glows[4] - GRID_FLOOR).abs() < 1e-4,
            "the dot ahead rests: {glows:?}"
        );
    }

    use super::*;

    fn far((x, y): (f32, f32)) -> f32 {
        x.hypot(y)
    }

    #[test]
    fn every_mark_stays_inside_its_square() {
        let edge = 0.5 / REACH;
        for mark in Mark::ALL {
            for step in 0..240 {
                let time = step as f32 / 240. * CYCLE * 2.;
                for index in 0..mark.comets() {
                    let (x, y) = mark.head(index, time);
                    assert!(
                        x.abs().max(y.abs()) + GLOW / REACH <= edge,
                        "{mark:?} leaves the square"
                    );
                }
                let (x, y) = mori_whole(step as f32 / 240.);
                assert!(x.abs().max(y.abs()) + TAIL_WIDTH / REACH <= edge);
            }
        }
    }

    #[test]
    fn every_mark_comes_back_to_where_it_started() {
        for mark in Mark::ALL {
            for index in 0..mark.comets() {
                let gap = far((
                    mark.head(index, 0.).0 - mark.head(index, CYCLE).0,
                    mark.head(index, 0.).1 - mark.head(index, CYCLE).1,
                ));
                assert!(gap < 1e-3, "{mark:?} jumps when it loops");
            }
        }
    }

    #[test]
    fn the_mori_comets_meet_at_the_bowl_and_reach_the_curls_mirrored() {
        let bottom = Mark::Mori.head(0, 0.);
        assert!(
            bottom.0.abs() < 1e-3 && bottom.1 > 0.5,
            "they start at the bottom of the bowl"
        );
        let (right, left) = (
            Mark::Mori.head(0, CYCLE / 2.),
            Mark::Mori.head(1, CYCLE / 2.),
        );
        assert!((right.0 + left.0).abs() < 1e-3 && (right.1 - left.1).abs() < 1e-3);
        assert!(right.1 < 0., "halfway through they are up in the curls");
        let tips = (mori_whole(0.), mori_whole(1.));
        assert!(
            (tips.0.0 + tips.1.0).abs() < 1e-3,
            "the stroke runs tip to tip"
        );
    }

    #[test]
    fn the_mori_path_is_even_so_the_comets_move_at_a_steady_pace() {
        let steps: Vec<f32> = (0..100)
            .map(|step| {
                let (a, b) = (
                    mori_half(step as f32 / 100.),
                    mori_half((step + 1) as f32 / 100.),
                );
                far((b.0 - a.0, b.1 - a.1))
            })
            .collect();
        let (short, long) = steps.iter().fold((f32::MAX, 0f32), |(lo, hi), &step| {
            (lo.min(step), hi.max(step))
        });
        assert!(long / short < 1.2, "steps range from {short} to {long}");
    }

    #[test]
    fn a_key_keeps_its_mark_and_keys_spread_over_every_mark() {
        assert_eq!(Mark::random((3, 1)), Mark::random((3, 1)));
        let seen: std::collections::HashSet<_> = (0..200)
            .map(|key| format!("{:?}", Mark::random(key)))
            .collect();
        assert_eq!(seen.len(), Mark::ALL.len());
    }

    #[test]
    fn the_band_lights_the_letter_it_is_over_and_leaves_the_far_ones_muted() {
        let letters = 8;
        let travel = letters as f32 + BAND * 2.;
        let over_fourth = (4. + BAND) / travel * SWEEP;
        assert!(
            glow(4, letters, over_fourth) > 0.99,
            "the letter under the band glows"
        );
        assert!(
            glow(0, letters, over_fourth) < 0.2,
            "a letter four away barely does"
        );
        assert!(
            glow(0, letters, 0.) < 0.4 && glow(letters - 1, letters, 0.) < 0.01,
            "the band starts before the first letter"
        );
    }
}
