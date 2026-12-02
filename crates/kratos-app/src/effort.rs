//! How hard a model thinks, and the meter that picks it: a track of dithered dots that thicken and change color as
//! the effort rises, with a pixel brain for a thumb. Max lights the brain's lobes each in its own color. The two
//! ultra levels past Max, offered only on Claude and OpenAI models, fire sparks through the brain and the track, and
//! Ultracode fans out a hand of three brains that take turns.

use std::time::Instant;

use gpui::{Bounds, Hsla, Pixels, Point, Rgba, Window, fill, point, px, rgb, rgba, size};

use crate::{
    provider::{Model, Provider},
    theme,
};

/// The meter's height, which the brain thumb fills.
pub(crate) const METER_HEIGHT: f32 = 28.;
/// The track's ink is laid in dots this many pixels square, as fine as the wallpaper's dither.
const DOT: f32 = 2.;
const TRACK: f32 = 14.;
/// One cell of the brain's bitmap, in pixels.
const CELL: f32 = 1.4;
/// How far the track's ends sit in from the meter's, so the thumb stays on the meter at Low and at the last level.
const PAD: f32 = 16.;
/// The space on the meter between Max and the ultra levels, which are not more of the same.
const ULTRA_GAP: f32 = 0.4;
/// How long the thumb takes to glide to a level, in seconds.
const GLIDE: f32 = 0.22;
/// The order a 4×4 ordered dither inks its dots in: a dot is inked once the density passes its rank out of 16.
const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
const BACKING: u32 = 0x161614;

/// The brain in side view, facing left, with its stem at the bottom: `X` is a dot.
const BRAIN: [&str; 16] = [
    "......XXXXX.XXX.....",
    "....XX....XX...XX...",
    "...X..XXX..X.X...X..",
    "..X..X.....X..XX..X.",
    ".X...X..XXX.X....X.X",
    ".X.XX..X.....X.XX..X",
    "X.....X..XXX.X.....X",
    "X.XXX.X.X...X..XXX.X",
    "X....X..X.X...X...XX",
    ".X.X...X..X.XX..XX.X",
    ".X..XXX..X...X.X...X",
    "..XX....X..XX..X..X.",
    "....XXXXXXX..XX.XX..",
    "............X.X.....",
    "............X..X....",
    "............XXXX....",
];
const BRAIN_COLUMNS: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Effort {
    Low,
    Medium,
    #[default]
    High,
    ExtraHigh,
    Max,
    Ultrathink,
    Ultracode,
}

impl Effort {
    pub(crate) const ALL: [Self; 7] = [
        Self::Low,
        Self::Medium,
        Self::High,
        Self::ExtraHigh,
        Self::Max,
        Self::Ultrathink,
        Self::Ultracode,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::ExtraHigh => "Extra high",
            Self::Max => "Max",
            Self::Ultrathink => "Ultrathink",
            Self::Ultracode => "Ultracode",
        }
    }

    /// The levels a model offers. The ultra levels are only on Claude's and OpenAI's models.
    pub(crate) fn offered(model: Model) -> &'static [Self] {
        match model.maker {
            Provider::Claude | Provider::OpenAi => &Self::ALL,
            _ => &Self::ALL[..5],
        }
    }

    /// This level, or the highest the model offers when it does not offer this one.
    pub(crate) fn within(self, model: Model) -> Self {
        let offered = Self::offered(model);
        if offered.contains(&self) {
            self
        } else {
            offered[offered.len() - 1]
        }
    }

    /// Where the level sits along the meter: Low at 1 up to Max at 5, then a gap before the ultra levels.
    pub(crate) fn stop(self) -> f32 {
        let place = self as usize as f32 + 1.;
        if matches!(self, Self::Ultrathink | Self::Ultracode) {
            place + ULTRA_GAP
        } else {
            place
        }
    }
}

/// The level of `levels` whose stop is closest to `at`.
pub(crate) fn nearest(levels: &[Effort], at: f32) -> Effort {
    levels
        .iter()
        .copied()
        .min_by(|a, b| (a.stop() - at).abs().total_cmp(&(b.stop() - at).abs()))
        .unwrap_or_default()
}

fn span(levels: &[Effort]) -> f32 {
    levels.last().map_or(1., |last| last.stop())
}

/// Where on the meter, as a stop, the pointer at `x` is.
pub(crate) fn at_x(meter: Bounds<Pixels>, x: Pixels, levels: &[Effort]) -> f32 {
    let run = f32::from(meter.size.width) - PAD * 2.;
    let span = span(levels);
    ((f32::from(x - meter.origin.x) - PAD) / run * span).clamp(1., span)
}

/// A part of the brain, lit in its own color at Max.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lobe {
    Frontal,
    Parietal,
    Temporal,
    Occipital,
    Cerebellum,
    Stem,
}

impl Lobe {
    pub(crate) const ALL: [Self; 6] = [
        Self::Frontal,
        Self::Parietal,
        Self::Temporal,
        Self::Occipital,
        Self::Cerebellum,
        Self::Stem,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Frontal => "Frontal",
            Self::Parietal => "Parietal",
            Self::Temporal => "Temporal",
            Self::Occipital => "Occipital",
            Self::Cerebellum => "Cerebellum",
            Self::Stem => "Stem",
        }
    }

    /// The lobe the brain's dot at `column` and `row` belongs to.
    fn of(column: usize, row: usize) -> Self {
        match (column, row) {
            (_, 13..) => Self::Stem,
            (13.., 9..) => Self::Cerebellum,
            (..=7, ..=9) => Self::Frontal,
            (15.., _) => Self::Occipital,
            (_, ..=4) => Self::Parietal,
            _ => Self::Temporal,
        }
    }
}

/// The meter's colors: one for each level up to Extra high, one for each lobe at Max, and the sparks of the ultra
/// levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colors {
    pub(crate) levels: [u32; 4],
    pub(crate) lobes: [u32; 6],
    pub(crate) spark: u32,
}

impl Default for Colors {
    fn default() -> Self {
        PRESETS[0].colors
    }
}

/// One color of the meter's that can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Level(usize),
    Lobe(Lobe),
    Spark,
}

impl Slot {
    pub(crate) const ALL: [Self; 11] = [
        Self::Level(0),
        Self::Level(1),
        Self::Level(2),
        Self::Level(3),
        Self::Lobe(Lobe::Frontal),
        Self::Lobe(Lobe::Parietal),
        Self::Lobe(Lobe::Temporal),
        Self::Lobe(Lobe::Occipital),
        Self::Lobe(Lobe::Cerebellum),
        Self::Lobe(Lobe::Stem),
        Self::Spark,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Level(level) => Effort::ALL[level].name(),
            Self::Lobe(lobe) => lobe.name(),
            Self::Spark => "Sparks",
        }
    }
}

impl Colors {
    pub(crate) fn get(&self, slot: Slot) -> u32 {
        match slot {
            Slot::Level(level) => self.levels[level],
            Slot::Lobe(lobe) => self.lobes[lobe as usize],
            Slot::Spark => self.spark,
        }
    }

    pub(crate) fn set(&mut self, slot: Slot, color: u32) {
        match slot {
            Slot::Level(level) => self.levels[level] = color,
            Slot::Lobe(lobe) => self.lobes[lobe as usize] = color,
            Slot::Spark => self.spark = color,
        }
    }

    /// The name of the preset these colors are, if they are one.
    pub(crate) fn preset(&self) -> Option<&'static str> {
        PRESETS
            .iter()
            .find(|preset| preset.colors == *self)
            .map(|preset| preset.name)
    }

    /// The color at `level`, from 0 at Low to 4 at Max: the levels' colors blend into each other, and from Extra
    /// high to Max into the color of `lobe`.
    fn tone(&self, level: f32, lobe: Lobe) -> Rgba {
        let level = level.clamp(0., 4.);
        if level >= 3. {
            return mix(self.levels[3], self.lobes[lobe as usize], level - 3.);
        }
        let low = level.floor() as usize;
        mix(self.levels[low], self.levels[low + 1], level - low as f32)
    }
}

pub(crate) struct Preset {
    pub(crate) name: &'static str,
    pub(crate) colors: Colors,
}

const fn preset(name: &'static str, levels: [u32; 4], lobes: [u32; 6], spark: u32) -> Preset {
    Preset {
        name,
        colors: Colors {
            levels,
            lobes,
            spark,
        },
    }
}

/// The palettes on offer, the default first. Editor accents are the colors of the editor themes developers use most;
/// Survey favorites lean on the colors people name as their favorites, blue and teal, and leave out orange and brown.
pub(crate) const PRESETS: [Preset; 9] = [
    preset(
        "Editor accents",
        [0x5C7A99, 0x56B6C2, 0x61AFEF, 0xC678DD],
        [0xE06C75, 0x98C379, 0x56B6C2, 0x61AFEF, 0xC678DD, 0x5C6370],
        0xFFFFFF,
    ),
    preset(
        "Survey favorites",
        [0x6E87B0, 0x5FA8A8, 0x7FA4E8, 0xA68CE0],
        [0x7FA4E8, 0x5FA8A8, 0x8FC79A, 0xA68CE0, 0xE08A9A, 0x8A93A6],
        0xFFFFFF,
    ),
    preset(
        "Pastel editor",
        [0x7F849C, 0x89B4FA, 0xB4BEFE, 0xCBA6F7],
        [0xF38BA8, 0xA6E3A1, 0x94E2D5, 0x89B4FA, 0xCBA6F7, 0x7F849C],
        0xFFFFFF,
    ),
    preset(
        "Anatomy chart",
        [0x8A9DC0, 0x8FB09A, 0xC98B8B, 0xA88FBF],
        [0xC98B8B, 0xBDB58C, 0x8FB09A, 0x8A9DC0, 0xA88FBF, 0x8F8B82],
        0xF4F1EA,
    ),
    preset(
        "Deep water",
        [0x7F8FA6, 0x6FA3A0, 0x8CC7C0, 0xB9D9E6],
        [0x6C8CC0, 0xB7C9D6, 0x6FA3A0, 0x9AB7D9, 0x8E86C4, 0x7D8590],
        0xF2F7FA,
    ),
    preset(
        "Aurora",
        [0x6F86A8, 0x6FA8A0, 0x8F9EDB, 0xB08FD8],
        [0xD88FB8, 0x8FC0D8, 0x6FA8A0, 0x8F9EDB, 0xB08FD8, 0x8A8798],
        0xFFFFFF,
    ),
    preset(
        "Phosphor green",
        [0x5E7D66, 0x6E9F78, 0x86C08F, 0xA8DDB0],
        [0x7FD18B, 0xC2E3B0, 0x5BA48A, 0x6FBFAE, 0xA3D9A5, 0x6A7A6D],
        0xE9FFE9,
    ),
    preset(
        "Wine and blush",
        [0xA08F8C, 0xB89497, 0xD08A8E, 0xC66A78],
        [0xC8605F, 0xE0B0A8, 0xD98C8C, 0xA0607A, 0x8C4F5E, 0x8E7E7C],
        0xFFEDEA,
    ),
    preset(
        "Ink and bone",
        [0x6E6A62, 0x8F8A80, 0xB5AFA3, 0xD3CDBF],
        [0xE8E3D6, 0xA8A296, 0xC9C3B4, 0x8A8478, 0xD9D3C5, 0x6E6A62],
        0xFFFFFF,
    ),
];

/// Parses a color typed as six hex digits, with or without a leading `#`.
pub(crate) fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn mix(from: u32, to: u32, amount: f32) -> Rgba {
    mix_rgba(rgb(from), rgb(to), amount)
}

fn faded(color: Rgba, alpha: f32) -> Hsla {
    Hsla::from(Rgba {
        a: alpha.clamp(0., 1.),
        ..color
    })
}

/// A steady pseudo-random number from 0 to 1 for three whole numbers, so a spark stays put until its moment passes.
fn noise(a: usize, b: usize, c: usize) -> f32 {
    let mut hash = (a as u32).wrapping_mul(0x9E37_79B1)
        ^ (b as u32).wrapping_mul(0x85EB_CA77)
        ^ (c as u32).wrapping_mul(0xC2B2_AE3D);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2C1B_3C6D);
    hash ^= hash >> 12;
    hash as f32 / u32::MAX as f32
}

/// Whether the dot at `column` and `row` is inked at `density` (0 to 1).
fn inked(column: usize, row: usize, density: f32) -> bool {
    (f32::from(BAYER[row % 4][column % 4]) + 0.5) / 16. < density
}

/// Where the thumb is: still on a level, gliding to one, or held under the pointer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Thumb {
    from: f32,
    to: f32,
    since: Instant,
    pub(crate) held: Option<f32>,
}

impl Thumb {
    pub(crate) fn new(effort: Effort) -> Self {
        Self {
            from: effort.stop(),
            to: effort.stop(),
            since: Instant::now(),
            held: None,
        }
    }

    /// The thumb's stop at `now`, easing out as it nears the level it glides to.
    fn at(self, now: Instant) -> f32 {
        if let Some(at) = self.held {
            return at;
        }
        let done = (now.duration_since(self.since).as_secs_f32() / GLIDE).min(1.);
        let eased = 1. - (1. - done).powi(3);
        self.from + (self.to - self.from) * eased
    }

    /// Glides from wherever the thumb is to `effort`, unless it is already headed there.
    pub(crate) fn glide_to(&mut self, effort: Effort) {
        if self.held.is_none() && self.to == effort.stop() {
            return;
        }
        let now = Instant::now();
        *self = Self {
            from: self.at(now),
            to: effort.stop(),
            since: now,
            held: None,
        };
    }
}

/// What the meter draws: the thumb, the levels it can stop on, and the colors.
#[derive(Clone, Copy)]
pub(crate) struct Meter {
    pub(crate) thumb: Thumb,
    pub(crate) levels: &'static [Effort],
    pub(crate) colors: Colors,
}

/// How far into each stage of the meter a stop is: `level` from 0 at Low to 4 at Max, then `ultra` from 0 at Max to 1
/// at Ultrathink, and `code` from 0 at Ultrathink to 1 at Ultracode.
#[derive(Clone, Copy)]
struct Stage {
    level: f32,
    ultra: f32,
    code: f32,
}

impl Stage {
    fn at(at: f32) -> Self {
        let max = Effort::Max.stop();
        let think = Effort::Ultrathink.stop();
        Self {
            level: (at - 1.).clamp(0., 4.),
            ultra: ((at - max) / (think - max)).clamp(0., 1.),
            code: ((at - think) / (Effort::Ultracode.stop() - think)).clamp(0., 1.),
        }
    }
}

/// Paints the meter in `bounds` as of `time`, the seconds the motion clock has run.
pub(crate) fn paint_meter(bounds: Bounds<Pixels>, meter: &Meter, time: f32, window: &mut Window) {
    let at = meter.thumb.at(Instant::now());
    let stage = Stage::at(at);
    let left = f32::from(bounds.origin.x);
    let width = f32::from(bounds.size.width);
    let x_of = |stop: f32| left + PAD + (width - PAD * 2.) * stop / span(meter.levels);
    let track = Bounds::new(
        point(bounds.origin.x, bounds.center().y - px(TRACK / 2.)),
        size(bounds.size.width, px(TRACK)),
    );
    window.paint_quad(fill(track, theme::on_glass()).corner_radii(px(5.)));
    if meter.levels.contains(&Effort::Ultrathink) {
        let from = x_of(Effort::Max.stop() + ULTRA_GAP / 2.);
        let stretch = Bounds::new(
            point(px(from), track.origin.y),
            size(track.right() - px(from), px(TRACK)),
        );
        let tint = faded(rgb(meter.colors.levels[3]), 0.1);
        window.paint_quad(fill(stretch, tint).corner_radii(px(5.)));
    }
    let thumb = x_of(at);
    let ink = Ink {
        colors: meter.colors,
        stage,
        time,
        full: x_of(Effort::Max.stop()) - left,
    };
    paint_fill(track, thumb, &ink, window);
    for stop in meter.levels.iter().map(|level| x_of(level.stop())) {
        if stop > thumb + 18. {
            let tick = Bounds::new(
                point(px(stop), bounds.center().y - px(3.)),
                size(px(1.), px(6.)),
            );
            window.paint_quad(fill(tick, theme::text_faint()));
        }
    }
    paint_thumb(point(px(thumb), bounds.center().y), &ink, window);
}

/// How the dots are inked at the thumb's stop.
struct Ink {
    colors: Colors,
    stage: Stage,
    time: f32,
    /// How far in from the track's start the dots grow solid, which is where Max sits.
    full: f32,
}

impl Ink {
    /// The color of the track's dot `x` pixels along, in `row`, when the fill runs `filled` pixels: the level's
    /// color, bands of the lobes' colors drifting along it from Extra high up, and sparks and running packets past
    /// Max.
    fn fill_dot(&self, x: f32, column: usize, row: usize, filled: f32) -> Rgba {
        let Stage { level, ultra, code } = self.stage;
        let drift = self.time * (12. + 30. * ultra);
        let band = ((x + drift) / 10.).floor().rem_euclid(6.) as usize;
        let mut color = self.colors.tone(level, Lobe::ALL[band]);
        if noise(column, row, (self.time * 12.) as usize) < 0.06 * ultra {
            color = rgb(self.colors.spark);
        }
        let packet = (0..3).any(|each| {
            let ahead = (self.time * 0.5 + each as f32 / 3.).fract() * filled;
            (x - ahead).abs() < 5.
        });
        if code > 0. && packet {
            color = mix_rgba(color, rgb(self.colors.spark), code);
        }
        color
    }

    /// How thick the track's ink is `x` pixels along: sparse at the start, solid by Max, with a ripple running through
    /// it that grows with the effort.
    fn density(&self, x: f32) -> f32 {
        let ripple = (0.05 + 0.08 * self.stage.level / 4.) * (x / 9. - self.time * 3.2).sin();
        0.15 + 0.85 * (x / self.full).min(1.) + ripple
    }
}

fn mix_rgba(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    let blend = |a: f32, b: f32| a + (b - a) * amount.clamp(0., 1.);
    Rgba {
        r: blend(from.r, to.r),
        g: blend(from.g, to.g),
        b: blend(from.b, to.b),
        a: 1.,
    }
}

fn paint_fill(track: Bounds<Pixels>, thumb: f32, ink: &Ink, window: &mut Window) {
    const INSET: f32 = 2.;
    let origin = track.origin + point(px(INSET), px(INSET));
    let filled = thumb - f32::from(origin.x);
    let rows = ((TRACK - INSET * 2.) / DOT) as usize;
    for column in 0..(filled.max(0.) / DOT) as usize {
        let x = column as f32 * DOT;
        let density = ink.density(x);
        for row in (0..rows).filter(|&row| inked(column, row, density)) {
            let at = origin + point(px(x), px(row as f32 * DOT));
            let color = ink.fill_dot(x, column, row, filled);
            window.paint_quad(fill(Bounds::new(at, size(px(DOT), px(DOT))), color));
        }
    }
}

/// The brain thumb centered on `center`. At Ultracode it fans out into three brains that take turns.
fn paint_thumb(center: Point<Pixels>, ink: &Ink, window: &mut Window) {
    let fan = if ink.stage.code > 0. { 3 } else { 1 };
    let turn = (ink.time * 2.6) as usize % fan;
    let spread = 6. * CELL * ink.stage.code;
    // The brains waiting their turn first, so the one thinking is on top.
    let order = (0..fan).filter(|&each| each != turn).chain([turn]);
    for each in order {
        let at = center - point(px(spread * each as f32), px(0.));
        let dim = if each == turn { 1. } else { 0.4 };
        paint_brain(at, &ink.colors, ink.stage, ink.time, dim, window);
    }
}

/// The brain's dots and their colors at `stage`. Every dot of the outline is drawn at every level, so the brain reads
/// as one at Low; the effort shows in its color and brightness.
fn brain_dots(
    colors: &Colors,
    stage: Stage,
    time: f32,
) -> impl Iterator<Item = (usize, usize, Hsla)> + '_ {
    let firing = (time * 9.) as usize;
    let bright = 0.8 + 0.2 * stage.level / 4.;
    BRAIN.iter().enumerate().flat_map(move |(row, line)| {
        line.bytes()
            .enumerate()
            .filter(|&(_, cell)| cell == b'X')
            .map(move |(column, _)| {
                let shimmer =
                    0.92 + 0.08 * (column as f32 * 0.6 + row as f32 * 0.4 - time * 3.).sin();
                let color = if noise(column, row, firing) < 0.09 * stage.ultra {
                    faded(rgb(colors.spark), 1.)
                } else {
                    faded(
                        colors.tone(stage.level, Lobe::of(column, row)),
                        bright * shimmer,
                    )
                };
                (column, row, color)
            })
    })
}

/// One brain centered on `center` over a dark tile, `dim` from 0 to 1 dimming it.
fn paint_brain(
    center: Point<Pixels>,
    colors: &Colors,
    stage: Stage,
    time: f32,
    dim: f32,
    window: &mut Window,
) {
    let brain = size(
        px(BRAIN_COLUMNS as f32 * CELL),
        px(BRAIN.len() as f32 * CELL),
    );
    let origin = center - point(brain.width / 2., brain.height / 2.);
    let tile = Bounds::new(origin - point(px(2.), px(2.)), brain + size(px(4.), px(4.)));
    window.paint_quad(
        fill(tile, rgb(BACKING))
            .corner_radii(px(5.))
            .border_widths(px(1.))
            .border_color(rgba(0xFFFFFF2E)),
    );
    for (column, row, color) in brain_dots(colors, stage, time) {
        let at = origin + point(px(column as f32 * CELL), px(row as f32 * CELL));
        let dot = Bounds::new(at, size(px(CELL), px(CELL)));
        window.paint_quad(fill(dot, color.opacity(dim)));
    }
}

/// A still brain at each level from Low to Max, for the settings page's preview.
pub(crate) fn paint_levels(bounds: Bounds<Pixels>, colors: &Colors, window: &mut Window) {
    let levels = &Effort::ALL[..5];
    let step = bounds.size.width / levels.len() as f32;
    for (index, level) in levels.iter().enumerate() {
        let center = point(
            bounds.origin.x + step * (index as f32 + 0.5),
            bounds.center().y,
        );
        paint_brain(center, colors, Stage::at(level.stop()), 0., 1., window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dots_at(density: f32) -> usize {
        (0..4)
            .flat_map(|row| (0..4).map(move |column| (column, row)))
            .filter(|&(column, row)| inked(column, row, density))
            .count()
    }

    #[test]
    fn the_dither_inks_more_dots_as_the_density_grows() {
        assert_eq!(dots_at(0.), 0, "no density inks nothing");
        assert_eq!(dots_at(0.5), 8, "half inks half the dots");
        assert_eq!(dots_at(1.), 16, "full density is solid");
        assert!(
            (1..=16).all(|step| { dots_at(step as f32 / 16.) >= dots_at((step - 1) as f32 / 16.) })
        );
    }

    #[test]
    fn each_level_sits_further_along_with_a_gap_before_the_ultra_levels() {
        let stops: Vec<f32> = Effort::ALL.into_iter().map(Effort::stop).collect();
        assert!(stops.windows(2).all(|pair| pair[0] < pair[1]));
        let step = Effort::Max.stop() - Effort::ExtraHigh.stop();
        assert!(Effort::Ultrathink.stop() - Effort::Max.stop() > step);
        for level in Effort::ALL {
            assert_eq!(nearest(&Effort::ALL, level.stop()), level);
        }
    }

    #[test]
    fn only_claude_and_openai_models_offer_the_ultra_levels() {
        for provider in Provider::ALL {
            for &model in provider.models() {
                let ultra = Effort::offered(model).contains(&Effort::Ultracode);
                let expected = matches!(model.maker, Provider::Claude | Provider::OpenAi);
                assert_eq!(ultra, expected, "{}", model.name);
            }
        }
        let grok = Provider::Grok.default_model();
        assert_eq!(Effort::Ultrathink.within(grok), Effort::Max);
        assert_eq!(Effort::Low.within(grok), Effort::Low);
    }

    #[test]
    fn the_pointer_maps_to_a_stop_within_the_offered_levels() {
        let meter = Bounds::new(point(px(100.), px(0.)), size(px(232.), px(METER_HEIGHT)));
        let five = &Effort::ALL[..5];
        assert_eq!(at_x(meter, px(0.), five), 1., "past the start is Low");
        assert_eq!(at_x(meter, px(1000.), five), Effort::Max.stop());
        assert_eq!(
            at_x(meter, px(1000.), &Effort::ALL),
            Effort::Ultracode.stop()
        );
        assert_eq!(
            nearest(five, at_x(meter, px(226.), five)),
            Effort::High,
            "the middle is High"
        );
    }

    #[test]
    fn the_brain_keeps_its_whole_outline_at_every_level() {
        let colors = Colors::default();
        let outline = |stop: f32| -> Vec<(usize, usize)> {
            brain_dots(&colors, Stage::at(stop), 0.)
                .map(|(column, row, _)| (column, row))
                .collect()
        };
        let every: usize = BRAIN.iter().map(|line| line.matches('X').count()).sum();
        assert_eq!(outline(Effort::Low.stop()).len(), every);
        assert_eq!(outline(Effort::Low.stop()), outline(Effort::Max.stop()));
        let faintest = brain_dots(&colors, Stage::at(1.), 0.)
            .map(|(_, _, color)| color.a)
            .fold(1., f32::min);
        assert!(
            faintest > 0.6,
            "Low is dimmer but clearly drawn: {faintest}"
        );
    }

    #[test]
    fn the_colors_run_through_the_levels_into_the_lobes_at_max() {
        let colors = Colors::default();
        let same = |a: Rgba, b: u32| {
            let b = rgb(b);
            [a.r - b.r, a.g - b.g, a.b - b.b]
                .iter()
                .all(|gap| gap.abs() < 1e-4)
        };
        assert!(same(colors.tone(0., Lobe::Frontal), colors.levels[0]));
        assert!(same(colors.tone(3., Lobe::Frontal), colors.levels[3]));
        assert!(
            !same(colors.tone(1.5, Lobe::Frontal), colors.levels[1]),
            "between levels it blends"
        );
        for lobe in Lobe::ALL {
            assert!(
                same(colors.tone(4., lobe), colors.lobes[lobe as usize]),
                "{lobe:?}"
            );
        }
    }

    #[test]
    fn every_lobe_has_dots_and_the_presets_have_distinct_names() {
        for lobe in Lobe::ALL {
            let dots = BRAIN.iter().enumerate().flat_map(|(row, line)| {
                line.bytes()
                    .enumerate()
                    .filter(move |&(column, cell)| cell == b'X' && Lobe::of(column, row) == lobe)
            });
            assert!(dots.count() > 0, "{lobe:?}");
        }
        assert!(BRAIN.iter().all(|line| line.len() == BRAIN_COLUMNS));
        let mut names: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        names.dedup();
        assert_eq!(names.len(), PRESETS.len());
        assert_eq!(Colors::default().preset(), Some("Editor accents"));
    }

    #[test]
    fn a_typed_color_needs_six_hex_digits() {
        assert_eq!(parse_hex("#61AFEF"), Some(0x61AFEF));
        assert_eq!(parse_hex(" c678dd "), Some(0xC678DD));
        assert_eq!(parse_hex("#61AFE"), None);
        assert_eq!(parse_hex("#61AFEG"), None);
        assert_eq!(parse_hex("+61AFEF"), None);
    }
}
