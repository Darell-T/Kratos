//! The thinking orb: a small round grid of square dots, like a patch of the dithered wallpaper, with a slow spiral of
//! light turning through it while the agent thinks.

use std::f32::consts::TAU;

use gpui::{Bounds, IntoElement, Styled, Window, canvas, fill, point, px, size};

use crate::{motion, theme};

/// Dots across, and the gap from one dot's start to the next.
const GRID: usize = 5;
const PITCH: f32 = 3.;
const DOT: f32 = 2.;
/// How long the spiral takes to turn once.
const TURN_SECONDS: f32 = 1.6;
/// How many arms the spiral has, and how far it twists from the middle out.
const ARMS: f32 = 1.;
const TWIST: f32 = 1.4;
/// The dimmest and brightest a dot gets.
const FLOOR: f32 = 0.12;
const PEAK: f32 = 0.95;

pub(crate) fn orb() -> impl IntoElement {
    let side = PITCH * GRID as f32;
    canvas(|_, _, _| {}, |bounds, (), window, _| paint(bounds, window))
        .size(px(side))
        .flex_none()
}

fn paint(bounds: Bounds<gpui::Pixels>, window: &mut Window) {
    let time = motion::frame(window);
    let color = theme::text();
    for (row, levels) in levels(time).iter().enumerate() {
        for (column, level) in levels.iter().enumerate() {
            let Some(level) = level else { continue };
            let origin = bounds.origin + point(px(column as f32 * PITCH), px(row as f32 * PITCH));
            let mut dot = color;
            dot.a = *level;
            window.paint_quad(fill(Bounds::new(origin, size(px(DOT), px(DOT))), dot));
        }
    }
}

/// How bright each dot is at `time` seconds, from `FLOOR` to `PEAK`. The corners fall outside the circle and have no
/// dot.
fn levels(time: f32) -> [[Option<f32>; GRID]; GRID] {
    let middle = (GRID - 1) as f32 / 2.;
    let turn = time / TURN_SECONDS;
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let (x, y) = (column as f32 - middle, row as f32 - middle);
            let distance = x.hypot(y) / middle;
            if distance > 1.15 {
                return None;
            }
            // The angle round the middle, as a fraction of a turn, bent by the distance out so the light spirals.
            let angle = y.atan2(x) / TAU + distance * TWIST / TAU * ARMS;
            let wave = 0.5 + 0.5 * ((angle - turn) * TAU * ARMS).cos();
            Some(FLOOR + (PEAK - FLOOR) * wave.powi(3))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_orb_is_round() {
        let levels = levels(0.);
        for (row, column) in [(0, 0), (0, GRID - 1), (GRID - 1, 0), (GRID - 1, GRID - 1)] {
            assert!(levels[row][column].is_none(), "corner {row},{column}");
        }
        assert!(levels[GRID / 2][GRID / 2].is_some(), "the middle has a dot");
    }

    #[test]
    fn every_dot_stays_in_range_and_the_light_moves() {
        let edge = |time| levels(time)[0][GRID / 2].unwrap();
        for step in 0..40 {
            let level = edge(step as f32 * 0.05);
            assert!((FLOOR..=PEAK).contains(&level), "{level}");
        }
        assert!(
            (edge(0.) - edge(TURN_SECONDS / 2.)).abs() > 0.3,
            "half a turn on, the top dot has changed"
        );
        assert!(
            (edge(0.) - edge(TURN_SECONDS)).abs() < 1e-3,
            "a full turn brings it back"
        );
    }
}
