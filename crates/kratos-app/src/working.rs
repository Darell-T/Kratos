//! The mark of a step at work in an agent's turn: eight short dashes round a ring. An unseen lead runs two laps in one
//! eased sweep, slow away, quick round and slow home. The dashes near it stretch toward it and grow lighter, then
//! settle back to eight even dashes, and the ring rests before it runs again. The motion is Zeron's working ring.

use std::f32::consts::PI;

use gpui::{
    Bounds, IntoElement, Path, PathBuilder, Pixels, Point, Rgba, Styled, Window, canvas, point, px,
};

use crate::motion;

const DASHES: usize = 8;
/// One run of the lead, and the rest after it, in seconds.
const RUN: f32 = 3.9;
const REST: f32 = 0.9;
/// The ring's radius and a dash's half width, as shares of the ring's side: a 24-unit glyph with radius 10 and stroke 2.
const RADIUS: f32 = 10. / 24.;
const HALF_WIDTH: f32 = 1. / 24.;
/// Half a resting dash's length in degrees, and how much a fully stretched dash grows and leans toward the lead.
const HALF_ARC: f32 = 10.95;
const GROWTH: f32 = 1.3;
const LEAN: f32 = 9.;
/// How far behind the lead the dashes are pulled from at full speed, in degrees. The pull trails the lead the faster it
/// goes.
const DRAG: f32 = 14.;
/// How far the pull reaches, in degrees: a little to the dashes ahead of it, further to those behind.
const REACH_AHEAD: f32 = 26.;
const REACH_BEHIND: f32 = 40.;
/// How much lighter a fully stretched dash is, or darker for a dark color.
const LIGHTEN: f32 = 0.6;

/// The ring `side` pixels square, in `color`.
pub(crate) fn working(color: Rgba, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(color, bounds, window),
    )
    .size(px(side))
    .flex_none()
}

fn paint(color: Rgba, bounds: Bounds<Pixels>, window: &mut Window) {
    let side = f32::from(bounds.size.width);
    let (radius, half_width) = (side * RADIUS, side * HALF_WIDTH);
    for dash in dashes(motion::frame(window)) {
        if let Some(path) = outline(bounds.center(), radius, half_width, dash) {
            window.paint_path(path, stretched(color, dash.stretch));
        }
    }
}

/// One dash at a moment: its middle and half its length, in degrees clockwise from the top, and how stretched it is,
/// from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dash {
    middle: f32,
    half: f32,
    stretch: f32,
}

/// Where each dash is `time` seconds in.
fn dashes(time: f32) -> [Dash; DASHES] {
    let at = time.rem_euclid(RUN + REST).min(RUN);
    let strength = smoothstep(0., 0.55, at) * (1. - smoothstep(RUN - 0.75, RUN, at));
    let share = at / RUN;
    let lead = 720. * (0.5 - 0.5 * (PI * share).cos());
    let pull = lead - DRAG * (PI * share).sin();
    std::array::from_fn(|index| {
        let home = 360. / DASHES as f32 * index as f32;
        let away = wrap(pull - home);
        let reach = if away < 0. { REACH_AHEAD } else { REACH_BEHIND };
        let stretch = strength * (-(away * away) / (reach * reach)).exp();
        Dash {
            middle: home + away.signum() * LEAN * stretch,
            half: HALF_ARC * (1. + GROWTH * stretch),
            stretch,
        }
    })
}

/// A dash's shape: a band along the ring with round ends.
fn outline(
    center: Point<Pixels>,
    radius: f32,
    half_width: f32,
    dash: Dash,
) -> Option<Path<Pixels>> {
    let at = |degrees: f32, reach: f32| {
        let angle = degrees.to_radians();
        point(
            center.x + px(reach * angle.sin()),
            center.y - px(reach * angle.cos()),
        )
    };
    let (start, end) = (dash.middle - dash.half, dash.middle + dash.half);
    let (outer, inner) = (radius + half_width, radius - half_width);
    let round = |radius: f32| point(px(radius), px(radius));
    let mut path = PathBuilder::fill();
    path.move_to(at(start, outer));
    path.arc_to(round(outer), px(0.), false, true, at(end, outer));
    path.arc_to(round(half_width), px(0.), false, true, at(end, inner));
    path.arc_to(round(inner), px(0.), false, false, at(start, inner));
    path.arc_to(round(half_width), px(0.), false, true, at(start, outer));
    path.close();
    path.build().ok()
}

/// `color` as a dash `stretch`ed this far draws it: lighter for a light color, darker for a dark one.
fn stretched(color: Rgba, stretch: f32) -> Rgba {
    let toward = if 0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b > 0.5 {
        1.
    } else {
        0.
    };
    let mix = |channel: f32| channel + (toward - channel) * LIGHTEN * stretch;
    Rgba {
        r: mix(color.r),
        g: mix(color.g),
        b: mix(color.b),
        a: color.a,
    }
}

/// An angle in degrees brought into -180 to 180.
fn wrap(degrees: f32) -> f32 {
    degrees - 360. * (degrees / 360.).round()
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_rests_as_eight_even_dashes() {
        for time in [0., RUN + 0.1, RUN + REST + RUN + 0.5] {
            for (index, dash) in dashes(time).into_iter().enumerate() {
                assert_eq!(dash.stretch, 0., "no dash is stretched at {time}s");
                assert_eq!(
                    dash.half, HALF_ARC,
                    "every dash is its resting length at {time}s"
                );
                assert_eq!(
                    dash.middle,
                    45. * index as f32,
                    "the dashes sit evenly round the ring at {time}s"
                );
            }
        }
    }

    #[test]
    fn while_it_runs_the_dashes_by_the_lead_stretch_toward_it() {
        // Halfway through, the lead has gone once round and is back at the top, at full speed, so it pulls from a little
        // behind the top.
        let dashes = dashes(RUN / 2.);
        let top = dashes[0];
        assert!(top.stretch > 0.5, "the dash at the top is stretched");
        assert!(top.half > HALF_ARC, "and longer");
        assert!(top.middle < 0., "and leans back toward the pull");
        let bottom = dashes[DASHES / 2];
        assert!(
            bottom.stretch < 0.01,
            "the dash across the ring hardly moves"
        );
    }

    #[test]
    fn a_stretched_dash_moves_away_from_the_middle_grey() {
        let light = Rgba {
            r: 0.9,
            g: 0.8,
            b: 0.7,
            a: 1.,
        };
        let dark = Rgba {
            r: 0.2,
            g: 0.1,
            b: 0.3,
            a: 1.,
        };
        assert!(
            stretched(light, 1.).g > light.g,
            "a light color grows lighter"
        );
        assert!(stretched(dark, 1.).g < dark.g, "a dark color grows darker");
        assert_eq!(
            stretched(light, 0.),
            light,
            "an unstretched dash keeps its color"
        );
    }
}
