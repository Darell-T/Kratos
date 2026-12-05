//! The home wallpaper moving like a sheet of paper while agents run. While an agent works, gusts of wind cross the
//! picture from its bottom left corner to its top right, lifting and shivering the picture's own dots as they pass.
//! While no agent works nothing is drawn, so the window does not redraw.

use std::sync::Arc;

use gpui::{
    App, Bounds, Corners, IntoElement, Pixels, RenderImage, Rgba, Styled, Window, canvas, fill,
    point, px, size,
};

use crate::{motion, threads::Thread};

/// Seconds from one gust to the next: the sweep across, then a rest.
const GUST_SECONDS: f32 = 3.4;
const SWEEP_SECONDS: f32 = 2.;
/// Half the width of a gust, as a share of the corner to corner distance.
const GUST_WIDTH: f32 = 0.09;
/// How far the paper lifts toward the top and shivers sideways at the middle of a gust, in window pixels.
const LIFT: f32 = 5.;
const SHIVER: f32 = 6.;
/// Side of the square pieces the paper moves in, in window pixels.
const TILE: f32 = 16.;
/// How much a shiver lightens or darkens the paper where it tilts toward or away from the light.
const SHADE: f32 = 0.12;

/// What the agents are doing, as the wallpaper shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stir {
    Still,
    Working,
}

/// How far a spot of the picture moves and how its light changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Ruffle {
    across: f32,
    up: f32,
    light: f32,
}

impl Stir {
    pub(crate) fn of<'a>(threads: impl IntoIterator<Item = &'a Thread>) -> Self {
        if threads.into_iter().any(Thread::is_working) {
            Self::Working
        } else {
            Self::Still
        }
    }

    /// How strongly the wind holds a spot at `seconds`, from 0 to 1. `along` is how far the spot is from the bottom
    /// left corner toward the top right one, from 0 to 1.
    fn hold(self, along: f32, seconds: f32) -> f32 {
        let held = match self {
            Self::Still => 0.,
            Self::Working => {
                let sweep = (seconds % GUST_SECONDS) / SWEEP_SECONDS;
                let front = -GUST_WIDTH + sweep * (1. + 2. * GUST_WIDTH);
                1. - (along - front).abs() / GUST_WIDTH
            }
        };
        let held = held.clamp(0., 1.);
        held * held * (3. - 2. * held)
    }

    /// Where the gust leaves the spot at `x`, `y` of the panel, measured in window pixels.
    fn ruffle(self, (x, y): (f32, f32), along: f32, seconds: f32) -> Ruffle {
        let held = self.hold(along, seconds);
        let flutter =
            (x * 0.012 + y * 0.008 + seconds * 6.).sin() * (y * 0.018 - seconds * 4.).sin();
        Ruffle {
            across: flutter * held * SHIVER,
            up: held * held * LIFT + flutter * held * LIFT * 0.6,
            light: 1. + SHADE * flutter * held,
        }
    }

    /// The moving paper over the panel, or nothing while it is still. `image` is the picture as drawn at `picture`,
    /// measured from the panel's top left.
    pub(crate) fn element(
        self,
        image: Arc<RenderImage>,
        picture: Bounds<Pixels>,
    ) -> Option<impl IntoElement> {
        (self != Self::Still).then(|| {
            canvas(
                |_, _, _| (),
                move |panel, (), window: &mut Window, _: &mut App| {
                    self.paint(&image, picture, panel, window);
                },
            )
            .absolute()
            .size_full()
        })
    }

    /// Draws each tile of the picture that the wind holds again, shifted to where the wind carries it and shaded as it
    /// tilts. The graphics card places each tile between pixels, so it drifts smoothly. Tiles the wind leaves alone are
    /// the picture underneath.
    fn paint(
        self,
        image: &Arc<RenderImage>,
        picture: Bounds<Pixels>,
        panel: Bounds<Pixels>,
        window: &mut Window,
    ) {
        let seconds = motion::frame(window);
        let (width, height) = (f32::from(panel.size.width), f32::from(panel.size.height));
        let picture = Bounds::new(panel.origin + picture.origin, picture.size);
        for row in 0..(height / TILE).ceil() as usize {
            for column in 0..(width / TILE).ceil() as usize {
                let (x, y) = (column as f32 * TILE, row as f32 * TILE);
                let middle = (x + TILE / 2., y + TILE / 2.);
                let along = (middle.0 / width + 1. - middle.1 / height) / 2.;
                if self.hold(along, seconds) <= 0. {
                    continue;
                }
                let ruffle = self.ruffle(middle, along, seconds);
                let shift = point(px(ruffle.across), px(-ruffle.up));
                let fitted = Bounds::new(picture.origin + shift, picture.size);
                let tile = Bounds::new(
                    panel.origin + point(px(x), px(y)) + shift,
                    size(px(TILE), px(TILE)),
                )
                .intersect(&fitted);
                window
                    .paint_image_fitted(tile, fitted, Corners::default(), image.clone(), 0, false)
                    .ok();
                window.paint_quad(fill(tile, shade(ruffle.light)));
            }
        }
    }
}

/// White over paper tilted toward the light and black over paper tilted away, as strong as the tilt.
fn shade(light: f32) -> Rgba {
    let level = if light > 1. { 1. } else { 0. };
    Rgba {
        r: level,
        g: level,
        b: level,
        a: (light - 1.).abs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_paper_never_moves() {
        for seconds in [0., 1.3, 7.] {
            for along in [0., 0.5, 1.] {
                assert_eq!(Stir::Still.hold(along, seconds), 0.);
            }
        }
    }

    #[test]
    fn a_gust_crosses_from_the_bottom_left_corner_to_the_top_right_one() {
        let working = Stir::Working;
        let early = 0.15 * SWEEP_SECONDS;
        let late = 0.85 * SWEEP_SECONDS;
        assert!(working.hold(0.1, early) > 0.5);
        assert_eq!(working.hold(0.9, early), 0.);
        assert_eq!(working.hold(0.1, late), 0.);
        assert!(working.hold(0.9, late) > 0.5);
    }

    #[test]
    fn the_paper_lies_flat_between_gusts() {
        let resting = (SWEEP_SECONDS + GUST_SECONDS) / 2.;
        for along in [0., 0.3, 0.6, 1.] {
            assert_eq!(Stir::Working.hold(along, resting), 0.);
        }
    }

    #[test]
    fn held_paper_lifts_and_flat_paper_keeps_its_place_and_light() {
        let held = Stir::Working.ruffle((200., 300.), 0.1, 0.15 * SWEEP_SECONDS);
        assert!(held.up > 0.);
        let flat = Stir::Working.ruffle((200., 300.), 0.9, 0.15 * SWEEP_SECONDS);
        assert_eq!(
            flat,
            Ruffle {
                across: 0.,
                up: 0.,
                light: 1.
            }
        );
    }

    #[test]
    fn only_a_working_thread_stirs_the_paper() {
        let threads = crate::threads::samples();
        assert!(threads.iter().any(Thread::is_working));
        assert_eq!(Stir::of(&threads), Stir::Working);
        assert_eq!(
            Stir::of(threads.iter().filter(|thread| !thread.is_working())),
            Stir::Still
        );
    }

    #[test]
    fn paper_tilted_toward_the_light_lightens_and_tilted_away_darkens() {
        assert_eq!(shade(1.1).r, 1.);
        assert!((shade(1.1).a - 0.1).abs() < 1e-5);
        assert_eq!(shade(0.9).r, 0.);
        assert!((shade(0.9).a - 0.1).abs() < 1e-5);
        assert_eq!(shade(1.).a, 0.);
    }
}
