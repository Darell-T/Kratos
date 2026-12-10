//! The marks of an agent at work and words with a band of the agent's color sweeping across them. Each mark is one
//! or more comets, bright heads with tapering tails, tracing a shape: an atom, the app icon, a figure eight, a ring or
//! three petals.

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

/// The shape a working mark traces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// Three comets on orbits tilted a third of a turn apart, round a pulsing nucleus.
    Atom,
    /// Two comets running from the bottom of the app icon's bowl out into its curls and back.
    Mori,
    /// The app icon drawing itself in one stroke, then erasing.
    MoriDrawn,
    Infinity,
    /// Two comets chasing round a ring, the gap between them opening and closing.
    Ring,
    /// Three petals.
    Trefoil,
}

/// Seconds from one sheen to the next, the share of that the sweep takes, and how dim the icon is outside the band.
const SHEEN: f32 = 1.8;
const SHEEN_SWEEP: f32 = 0.6;
const SHEEN_DIM: f32 = 0.5;
/// The band's layers, widest first: each window's half width as a share of the icon, and its copy's strength.
const SHEEN_LAYERS: [(f32, f32); 4] = [(0.34, 0.2), (0.24, 0.35), (0.15, 0.6), (0.07, 1.)];
/// Seconds for a breathing icon to fade and come back.
const BREATH: f32 = 1.4;
/// Seconds for a mark to come back to where it started.
const CYCLE: f32 = 2.4;
/// How far the shapes reach from the middle, as a share of the mark's side.
const REACH: f32 = 0.4;
/// A tail's width at its head, a head's radius, and its glow's radius, as shares of the mark's side.
const TAIL_WIDTH: f32 = 0.072;
const HEAD: f32 = 0.05;
const GLOW: f32 = 0.085;
const GLOW_ALPHA: f32 = 0.13;
/// How strongly Mori's faint icon shows under its comets.
const OUTLINE_ALPHA: f32 = 0.28;
/// The fewest pixels a tail's width, a head's radius and a glow's radius take, so a small mark in the sidebar still
/// shows its comets.
const TAIL_FLOOR: f32 = 1.3;
const HEAD_FLOOR: f32 = 1.3;
const GLOW_FLOOR: f32 = 2.4;
/// Pieces a tail is drawn in, each narrower and fainter than the one ahead.
const TAIL_PIECES: usize = 18;
/// How long the band takes to cross the words and leave, in seconds, and its half width in letters.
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

    /// A mark chosen at random for `key`. The same key gets the same mark until Kratos restarts, so a working row keeps
    /// its mark while it redraws.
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

    /// How many seconds behind its head a comet's tail reaches.
    fn tail(self) -> f32 {
        match self {
            Self::Atom | Self::Mori => 0.32,
            Self::Ring => 0.38,
            Self::Infinity => 0.55,
            Self::Trefoil => 0.6,
            Self::MoriDrawn => 0.,
        }
    }

    /// Where the `index`th comet's head is `time` seconds in, from the middle, with the shape's reach as 1.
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

/// A `side` pixels square icon, dimmed, with a band of light sweeping across it and then resting, to show its thread
/// is working. GPUI draws an icon in one color, so the band is full-color copies of the icon seen through narrow
/// windows that slide across it, a wide faint one under a narrow bright one.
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

/// `icon` breathing, fading and shrinking a little then coming back, to show its thread needs you.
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

/// A working mark `side` pixels square, in `color`.
pub(crate) fn working(mark: Mark, color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint_mark(mark, color, bounds, window),
    )
    .size(px(side))
    .flex_none()
}

/// The share of a lap `share` is at, sped up through the middle of the lap and slowed at its ends.
fn surge(share: f32) -> f32 {
    share + 0.07 * (TAU * share).sin()
}

/// From 0 to 1 and back over a cycle, easing in and out at each end.
fn there_and_back(time: f32) -> f32 {
    let half = CYCLE / 2.;
    let at = time.rem_euclid(CYCLE);
    ease(if at < half { at / half } else { 2. - at / half })
}

fn ease(share: f32) -> f32 {
    0.5 - 0.5 * (PI * share.clamp(0., 1.)).cos()
}

/// A point `share` of the way round the `index`th atom orbit, tilted `index` sixths of a turn.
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

/// The app icon traced in one stroke `share` of the way from the left curl's tip to the right one's.
fn mori_whole(share: f32) -> (f32, f32) {
    if share < 0.5 {
        mirrored(mori_half(1. - share * 2.), true)
    } else {
        mori_half(share * 2. - 1.)
    }
}

/// The right half of the app icon (`assets/app/mori.svg`), `share` of the way along it by length: from the bottom of
/// the bowl, up its right side, and round into the curl.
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

/// The icon's right half sampled evenly by length, centred and scaled so it reaches about 1 from the middle.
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

/// `points` resampled to `count` + 1 points spaced evenly along the line through them.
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

/// Turns a mark's own coordinates into the window's.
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

    /// `share` of the mark's side, and at least `floor` pixels.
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

/// A comet whose head is at `head(time)`, its tail where the head was over the last `tail` seconds.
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

/// The app icon, faint, for Mori's comets to run along, so the shape reads even when the mark is small.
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

/// The icon written from its left curl to its right one, then rubbed out from the left.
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

/// `words` in the muted text color, with a band of `color` sweeping across them while the agent works.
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

/// How much of the band's color the `index`th of `letters` letters takes `time` seconds in, from 0 to 1. The band
/// starts before the first letter and leaves past the last.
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
