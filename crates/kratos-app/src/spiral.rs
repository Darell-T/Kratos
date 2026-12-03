//! The mark of a thread at work, in the sidebar and on its tab: a small grid of square dots, like a patch of the
//! dithered wallpaper, where a short bright tail runs clockwise from the top left corner, spiralling in to the middle,
//! then starts again at the corner.

use gpui::{Bounds, IntoElement, Pixels, Rgba, Styled, Window, canvas, fill, point, px, size};

use crate::motion;

/// Dots across and down. Odd, so the spiral ends on a single dot in the middle.
const GRID: usize = 3;
const CELLS: usize = GRID * GRID;
/// How long the tail takes to move on by one dot, and how many dots it covers.
const STEP_SECONDS: f32 = 0.1;
const TAIL: f32 = 4.;
/// How bright a dot is when the tail is away from it.
const UNLIT: f32 = 0.16;
/// A dot's width as a share of the distance from one dot's start to the next.
const DOT_SHARE: f32 = 0.6;

/// The grid `side` pixels square, its dots in `color`.
pub(crate) fn spiral(color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(color, bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn paint(color: Rgba, bounds: Bounds<Pixels>, window: &mut Window) {
    let levels = levels(motion::frame(window));
    // Measured in the screen's own pixels and rounded to whole ones, so every dot is drawn the same size; dots that
    // fall between pixels come out a pixel wider or narrower than their neighbors.
    let scale = window.scale_factor();
    let side = f32::from(bounds.size.width) * scale;
    // The last dot ends at the far edge: (GRID - 1) pitches and one dot make the side.
    let pitch = (side / (GRID as f32 - 1. + DOT_SHARE)).floor();
    let dot = (pitch * DOT_SHARE).round().max(1.);
    let inset = ((side - pitch * (GRID as f32 - 1.) - dot) / 2.).floor();
    let start = (
        (f32::from(bounds.origin.x) * scale).round() + inset,
        (f32::from(bounds.origin.y) * scale).round() + inset,
    );
    let dot = px(dot / scale);
    for (row, cells) in ORDER.iter().enumerate() {
        for (column, &place) in cells.iter().enumerate() {
            let at = point(
                px((start.0 + column as f32 * pitch) / scale),
                px((start.1 + row as f32 * pitch) / scale),
            );
            let mut lit = color;
            lit.a *= levels[place];
            window.paint_quad(fill(Bounds::new(at, size(dot, dot)), lit));
        }
    }
}

/// Each dot's place in the spiral, by row and column: 0 at the top left, then clockwise round the edge and inward.
const ORDER: [[usize; GRID]; GRID] = spiral_order();

const fn spiral_order() -> [[usize; GRID]; GRID] {
    let mut order = [[0; GRID]; GRID];
    let (mut top, mut bottom, mut left, mut right) = (0, GRID - 1, 0, GRID - 1);
    let mut next = 0;
    while next < CELLS {
        let mut column = left;
        while column <= right && next < CELLS {
            order[top][column] = next;
            next += 1;
            column += 1;
        }
        let mut row = top + 1;
        while row <= bottom && next < CELLS {
            order[row][right] = next;
            next += 1;
            row += 1;
        }
        let mut column = right;
        while column > left && next < CELLS {
            order[bottom][column - 1] = next;
            next += 1;
            column -= 1;
        }
        let mut row = bottom;
        while row > top + 1 && next < CELLS {
            order[row - 1][left] = next;
            next += 1;
            row -= 1;
        }
        top += 1;
        left += 1;
        bottom = bottom.saturating_sub(1);
        right = right.saturating_sub(1);
    }
    order
}

/// How bright the dot at each place in the spiral is, `time` seconds in. The tail's head is the brightest dot, and
/// the dots behind it dim back down to unlit. Once the head has passed the middle and the tail has gone, the head
/// starts again at the corner.
fn levels(time: f32) -> [f32; CELLS] {
    let round = STEP_SECONDS * (CELLS as f32 + TAIL);
    let head = time.rem_euclid(round) / STEP_SECONDS;
    std::array::from_fn(|place| {
        let behind = head - place as f32;
        if (0. ..TAIL).contains(&behind) {
            UNLIT + (1. - UNLIT) * (1. - behind / TAIL)
        } else {
            UNLIT
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spiral_runs_clockwise_from_the_corner_to_the_middle() {
        assert_eq!(ORDER[0], [0, 1, 2], "along the top");
        assert_eq!(ORDER.map(|row| row[GRID - 1]), [2, 3, 4], "down the right");
        assert_eq!(ORDER[GRID - 1], [6, 5, 4], "back along the bottom");
        assert_eq!(ORDER.map(|row| row[0]), [0, 7, 6], "up the left");
        assert_eq!(ORDER[GRID / 2][GRID / 2], CELLS - 1, "the middle is last");
    }

    #[test]
    fn a_tail_runs_into_the_middle_then_starts_again_at_the_corner() {
        let early = levels(STEP_SECONDS * 5.);
        assert_eq!(early[5], 1., "the head is fully lit");
        assert!(
            early[4] < early[5] && early[2] < early[4] && early[2] > UNLIT,
            "the dots behind it dim the further back they are"
        );
        assert_eq!(early[1], UNLIT, "past the tail is unlit");
        assert_eq!(early[6], UNLIT, "ahead of the head is unlit");
        let middle = levels(STEP_SECONDS * (CELLS as f32 - 1.));
        assert_eq!(middle[CELLS - 1], 1., "the head reaches the middle");
        let gone = levels(STEP_SECONDS * (CELLS as f32 - 1. + TAIL) + 0.01);
        assert!(
            gone.iter().all(|level| *level == UNLIT),
            "the tail fades out"
        );
        let again = levels(STEP_SECONDS * (CELLS as f32 + TAIL) + 0.001);
        assert!(again[0] > 0.9, "the head starts again at the corner");
    }
}
