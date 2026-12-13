mod math;

use std::time::Instant;

use gpui::{Bounds, Hsla, Pixels, Point, Rgba, Window, fill, point, px, rgb, size};

use crate::{provider::Model, theme};

pub(crate) const METER_HEIGHT: f32 = 28.;
const DOT: f32 = 2.;
const TRACK: f32 = 14.;
const EDGE: f32 = BLOCK_WIDTH / 2. + 1.5;
const BLOCK_WIDTH: f32 = 9.;
const BAR_WIDTH: f32 = 3.;
const CARET_HEIGHT: f32 = 20.;
const GRIP_CHANGE: f32 = 0.14;
const ULTRA_GAP: f32 = 0.4;
const GLIDE: f32 = 0.22;
pub(crate) const BAYER: [[u8; 4]; 4] =
    [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Effort {
    Low,
    Medium,
    #[default]
    High,
    ExtraHigh,
    Max,
    Ultra,
    Ultrathink,
    Ultracode,
}

pub(crate) const UP_TO_XHIGH: &[Effort] =
    &[Effort::Low, Effort::Medium, Effort::High, Effort::ExtraHigh];

pub(crate) const UP_TO_MAX: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
];

pub(crate) const OPENAI_ULTRA: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
    Effort::Ultra,
];

pub(crate) const CLAUDE_ULTRA: &[Effort] = &[
    Effort::Low,
    Effort::Medium,
    Effort::High,
    Effort::ExtraHigh,
    Effort::Max,
    Effort::Ultrathink,
    Effort::Ultracode,
];

impl Effort {
    pub(crate) const ALL: [Self; 8] = [
        Self::Low,
        Self::Medium,
        Self::High,
        Self::ExtraHigh,
        Self::Max,
        Self::Ultra,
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
            Self::Ultra => "Ultra",
            Self::Ultrathink => "Ultrathink",
            Self::Ultracode => "Ultracode",
        }
    }

    pub(crate) fn offered(model: Model) -> &'static [Self] {
        model.efforts
    }

    pub(crate) fn within(self, model: Model) -> Self {
        let offered = Self::offered(model);
        if offered.contains(&self) {
            self
        } else {
            offered[offered.len() - 1]
        }
    }

    pub(crate) fn stop(self) -> f32 {
        match self {
            Self::Low => 1.,
            Self::Medium => 2.,
            Self::High => 3.,
            Self::ExtraHigh => 4.,
            Self::Max => 5.,
            Self::Ultra | Self::Ultrathink => 6. + ULTRA_GAP,
            Self::Ultracode => 7. + ULTRA_GAP,
        }
    }
}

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

pub(crate) fn at_x(meter: Bounds<Pixels>, x: Pixels, levels: &[Effort]) -> f32 {
    let run = f32::from(meter.size.width) - EDGE * 2.;
    let span = span(levels);
    if run <= 0. || span <= 1. {
        return 1.;
    }
    ((f32::from(x - meter.origin.x) - EDGE) / run * (span - 1.) + 1.).clamp(1., span)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colors {
    pub(crate) levels: [u32; 4],
    pub(crate) spark: u32,
}

impl Default for Colors {
    fn default() -> Self {
        PRESETS[0].colors
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Level(usize),
    Spark,
}

impl Slot {
    pub(crate) const ALL: [Self; 5] = [
        Self::Level(0),
        Self::Level(1),
        Self::Level(2),
        Self::Level(3),
        Self::Spark,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Level(level) => Effort::ALL[level].name(),
            Self::Spark => "Sparks",
        }
    }
}

impl Colors {
    pub(crate) fn get(&self, slot: Slot) -> u32 {
        match slot {
            Slot::Level(level) => self.levels[level],
            Slot::Spark => self.spark,
        }
    }

    pub(crate) fn set(&mut self, slot: Slot, color: u32) {
        match slot {
            Slot::Level(level) => self.levels[level] = color,
            Slot::Spark => self.spark = color,
        }
    }

    pub(crate) fn preset(&self) -> Option<&'static str> {
        PRESETS
            .iter()
            .find(|preset| preset.colors == *self)
            .map(|preset| preset.name)
    }

    fn tone(&self, level: f32) -> Rgba {
        let level = level.clamp(0., 3.);
        let low = (level.floor() as usize).min(2);
        mix(self.levels[low], self.levels[low + 1], level - low as f32)
    }
}

pub(crate) struct Preset {
    pub(crate) name: &'static str,
    pub(crate) colors: Colors,
}

const fn preset(name: &'static str, levels: [u32; 4], spark: u32) -> Preset {
    Preset {
        name,
        colors: Colors { levels, spark },
    }
}

pub(crate) const PRESETS: [Preset; 9] = [
    preset(
        "Editor accents",
        [0x5C7A99, 0x56B6C2, 0x61AFEF, 0xC678DD],
        0xFFFFFF,
    ),
    preset(
        "Survey favorites",
        [0x6E87B0, 0x5FA8A8, 0x7FA4E8, 0xA68CE0],
        0xFFFFFF,
    ),
    preset(
        "Pastel editor",
        [0x7F849C, 0x89B4FA, 0xB4BEFE, 0xCBA6F7],
        0xFFFFFF,
    ),
    preset(
        "Anatomy chart",
        [0x8A9DC0, 0x8FB09A, 0xC98B8B, 0xA88FBF],
        0xF4F1EA,
    ),
    preset(
        "Deep water",
        [0x7F8FA6, 0x6FA3A0, 0x8CC7C0, 0xB9D9E6],
        0xF2F7FA,
    ),
    preset("Aurora", [0x6F86A8, 0x6FA8A0, 0x8F9EDB, 0xB08FD8], 0xFFFFFF),
    preset(
        "Phosphor green",
        [0x5E7D66, 0x6E9F78, 0x86C08F, 0xA8DDB0],
        0xE9FFE9,
    ),
    preset(
        "Wine and blush",
        [0xA08F8C, 0xB89497, 0xD08A8E, 0xC66A78],
        0xFFEDEA,
    ),
    preset(
        "Ink and bone",
        [0x6E6A62, 0x8F8A80, 0xB5AFA3, 0xD3CDBF],
        0xFFFFFF,
    ),
];

pub(crate) fn parse_hex(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    (digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(digits, 16).ok())
        .flatten()
}

fn mix(from: u32, to: u32, amount: f32) -> Rgba {
    theme::blend(rgb(from), rgb(to), amount)
}

fn faded(color: Rgba, alpha: f32) -> Hsla {
    Hsla::from(Rgba {
        a: alpha.clamp(0., 1.),
        ..color
    })
}

fn noise(a: usize, b: usize, c: usize) -> f32 {
    let mut hash = (a as u32).wrapping_mul(0x9E37_79B1)
        ^ (b as u32).wrapping_mul(0x85EB_CA77)
        ^ (c as u32).wrapping_mul(0xC2B2_AE3D);
    hash ^= hash >> 15;
    hash = hash.wrapping_mul(0x2C1B_3C6D);
    hash ^= hash >> 12;
    hash as f32 / u32::MAX as f32
}

fn inked(column: usize, row: usize, density: f32) -> bool {
    (f32::from(BAYER[row % 4][column % 4]) + 0.5) / 16. < density
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlideKind {
    Steady,
    Landing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ThumbState {
    Gliding { from: f32, to: f32, kind: GlideKind },
    Held(f32),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Thumb {
    since: Instant,
    state: ThumbState,
}

impl Thumb {
    pub(crate) fn new(effort: Effort) -> Self {
        let stop = effort.stop();
        Self {
            since: Instant::now(),
            state: ThumbState::Gliding {
                from: stop,
                to: stop,
                kind: GlideKind::Steady,
            },
        }
    }

    pub(crate) fn held(self) -> Option<f32> {
        match self.state {
            ThumbState::Held(at) => Some(at),
            ThumbState::Gliding { .. } => None,
        }
    }

    pub(crate) fn hold(&mut self, at: f32) {
        if !matches!(self.state, ThumbState::Held(_)) {
            self.since = Instant::now();
        }
        self.state = ThumbState::Held(at);
    }

    fn at(self, now: Instant) -> f32 {
        match self.state {
            ThumbState::Held(at) => at,
            ThumbState::Gliding { from, to, .. } => {
                let done = (now.duration_since(self.since).as_secs_f32() / GLIDE).min(1.);
                from + (to - from) * ease_out(done)
            }
        }
    }

    fn width(self, now: Instant) -> f32 {
        let done = ease_out((now.duration_since(self.since).as_secs_f32() / GRIP_CHANGE).min(1.));
        match self.state {
            ThumbState::Gliding {
                kind: GlideKind::Steady,
                ..
            } => BLOCK_WIDTH,
            ThumbState::Held(_) => BLOCK_WIDTH + (BAR_WIDTH - BLOCK_WIDTH) * done,
            ThumbState::Gliding {
                kind: GlideKind::Landing,
                ..
            } => BAR_WIDTH + (BLOCK_WIDTH - BAR_WIDTH) * done,
        }
    }

    pub(crate) fn glide_to(&mut self, effort: Effort) {
        let next = effort.stop();
        let kind = match self.state {
            ThumbState::Gliding { to, .. } if to == next => return,
            ThumbState::Gliding { .. } => GlideKind::Steady,
            ThumbState::Held(_) => GlideKind::Landing,
        };
        let now = Instant::now();
        *self = Self {
            since: now,
            state: ThumbState::Gliding {
                from: self.at(now),
                to: next,
                kind,
            },
        };
    }
}

fn ease_out(done: f32) -> f32 {
    1. - (1. - done).powi(3)
}

#[derive(Clone, Copy)]
pub(crate) struct Meter {
    pub(crate) thumb: Thumb,
    pub(crate) levels: &'static [Effort],
    pub(crate) colors: Colors,
}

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

pub(crate) fn paint_meter(bounds: Bounds<Pixels>, meter: &Meter, time: f32, window: &mut Window) {
    let now = Instant::now();
    let at = meter.thumb.at(now);
    let stage = Stage::at(at);
    let left = f32::from(bounds.origin.x);
    let width = f32::from(bounds.size.width);
    let span = span(meter.levels);
    let x_of = |stop: f32| {
        let ratio = if span <= 1. {
            0.
        } else {
            (stop - 1.) / (span - 1.)
        };
        left + EDGE + (width - EDGE * 2.).max(0.) * ratio
    };
    let track = Bounds::new(
        point(bounds.origin.x, bounds.center().y - px(TRACK / 2.)),
        size(bounds.size.width, px(TRACK)),
    );
    window.paint_quad(fill(track, theme::on_glass()).corner_radii(px(5.)));
    if meter
        .levels
        .iter()
        .any(|level| level.stop() > Effort::Max.stop())
    {
        let from = x_of(Effort::Max.stop() + ULTRA_GAP / 2.);
        let stretch = Bounds::new(
            point(px(from), track.origin.y),
            size(track.right() - px(from), px(TRACK)),
        );
        let tint = faded(rgb(meter.colors.levels[3]), 0.05);
        window.paint_quad(fill(stretch, tint).corner_radii(px(5.)));
    }
    let thumb = x_of(at);
    let ink = Ink {
        colors: meter.colors,
        stage,
        effort: nearest(meter.levels, at),
        time,
        full: x_of(Effort::Max.stop()) - left,
    };
    paint_fill(track, thumb, &ink, window);
    for stop in meter.levels.iter().map(|level| x_of(level.stop())) {
        if stop > thumb + BLOCK_WIDTH + 4. {
            let tick = Bounds::new(
                point(px(stop), bounds.center().y - px(3.)),
                size(px(1.), px(6.)),
            );
            window.paint_quad(fill(tick, theme::text_faint()));
        }
    }
    paint_caret(
        point(px(thumb), bounds.center().y),
        meter.thumb.width(now),
        window,
    );
}

fn paint_caret(center: Point<Pixels>, width: f32, window: &mut Window) {
    let caret = Bounds::new(
        center - point(px(width / 2.), px(CARET_HEIGHT / 2.)),
        size(px(width), px(CARET_HEIGHT)),
    );
    let outline = Bounds::new(
        caret.origin - point(px(1.), px(1.)),
        caret.size + size(px(2.), px(2.)),
    );
    window.paint_quad(fill(outline, gpui::black().opacity(0.4)).corner_radii(px(3.5)));
    window.paint_quad(fill(caret, theme::text()).corner_radii(px(2.5)));
}

struct Ink {
    colors: Colors,
    stage: Stage,
    effort: Effort,
    time: f32,
    full: f32,
}

impl Ink {
    fn fill_dot(&self, x: f32, column: usize, row: usize, filled: f32) -> Rgba {
        let Stage { level, ultra, code } = self.stage;
        let mut color = self.colors.tone(level);
        if noise(column, row, (self.time * 12.) as usize) < 0.06 * ultra {
            color = rgb(self.colors.spark);
        }
        let packet = (0..3).any(|each| {
            let ahead = (self.time * 0.5 + each as f32 / 3.).fract() * filled;
            (x - ahead).abs() < 5.
        });
        if code > 0. && packet {
            color = theme::blend(color, rgb(self.colors.spark), code);
        }
        color
    }

    fn density(&self, x: f32) -> f32 {
        let ripple = (0.05 + 0.08 * self.stage.level / 4.) * (x / 9. - self.time * 3.2).sin();
        0.15 + 0.85 * (x / self.full).min(1.) + ripple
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
        let kept = |&row: &usize| {
            inked(column, row, density) && !math::etched(ink.effort, column, row, ink.time)
        };
        for row in (0..rows).filter(kept) {
            let at = origin + point(px(x), px(row as f32 * DOT));
            let color = ink.fill_dot(x, column, row, filled);
            window.paint_quad(fill(Bounds::new(at, size(px(DOT), px(DOT))), color));
        }
    }
}

pub(crate) fn paint_levels(bounds: Bounds<Pixels>, colors: &Colors, window: &mut Window) {
    const GUTTER: f32 = 3.;
    let levels = &Effort::ALL[..5];
    let step = f32::from(bounds.size.width) / levels.len() as f32;
    for (index, &effort) in levels.iter().enumerate() {
        let track = Bounds::new(
            point(
                bounds.origin.x + px(step * index as f32 + GUTTER),
                bounds.center().y - px(TRACK / 2.),
            ),
            size(px(step - GUTTER * 2.), px(TRACK)),
        );
        window.paint_quad(fill(track, theme::on_glass()).corner_radii(px(5.)));
        let ink = Ink {
            colors: *colors,
            stage: Stage::at(effort.stop()),
            effort,
            time: 0.,
            full: (step - GUTTER * 2.) * levels.len() as f32 / (index + 1) as f32,
        };
        paint_fill(track, f32::from(track.right()), &ink, window);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::provider::Provider;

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
        for levels in [CLAUDE_ULTRA, OPENAI_ULTRA, UP_TO_MAX, UP_TO_XHIGH] {
            let stops: Vec<f32> = levels.iter().copied().map(Effort::stop).collect();
            assert!(stops.windows(2).all(|pair| pair[0] < pair[1]));
            for &level in levels {
                assert_eq!(nearest(levels, level.stop()), level);
            }
        }
        let step = Effort::Max.stop() - Effort::ExtraHigh.stop();
        assert!(Effort::Ultra.stop() - Effort::Max.stop() > step);
        assert!(Effort::Ultrathink.stop() - Effort::Max.stop() > step);
    }

    #[test]
    fn each_model_clamps_effort_to_its_own_highest_level() {
        for provider in Provider::ALL {
            for &model in provider.models() {
                let top = *model.efforts.last().unwrap();
                assert_eq!(Effort::Ultracode.within(model), top, "{}", model.name);
            }
        }
        let grok = Provider::GrokBuild.default_model();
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
    fn the_colors_run_through_the_levels_and_hold_from_extra_high() {
        let colors = Colors::default();
        let same = |a: Rgba, b: u32| {
            let b = rgb(b);
            [a.r - b.r, a.g - b.g, a.b - b.b]
                .iter()
                .all(|gap| gap.abs() < 1e-4)
        };
        assert!(same(colors.tone(0.), colors.levels[0]));
        assert!(same(colors.tone(3.), colors.levels[3]));
        assert!(same(colors.tone(4.), colors.levels[3]));
        assert!(
            !same(colors.tone(1.5), colors.levels[1]),
            "between levels it blends"
        );
    }

    #[test]
    fn the_presets_have_distinct_names_and_colors() {
        let mut names: Vec<&str> = PRESETS.iter().map(|preset| preset.name).collect();
        names.dedup();
        assert_eq!(names.len(), PRESETS.len());
        for (index, preset) in PRESETS.iter().enumerate() {
            assert_eq!(preset.colors.preset(), Some(PRESETS[index].name));
        }
        assert_eq!(Colors::default().preset(), Some("Editor accents"));
    }

    #[test]
    fn the_block_thins_to_a_bar_while_held_and_widens_back_when_it_lands() {
        let later = |thumb: Thumb| thumb.width(Instant::now() + Duration::from_secs(1));
        let mut thumb = Thumb::new(Effort::High);
        assert_eq!(thumb.width(Instant::now()), BLOCK_WIDTH);
        thumb.hold(2.6);
        assert_eq!(thumb.held(), Some(2.6));
        assert_eq!(later(thumb), BAR_WIDTH);
        thumb.glide_to(Effort::High);
        assert_eq!(thumb.held(), None);
        assert!(thumb.width(Instant::now()) < BLOCK_WIDTH);
        assert_eq!(later(thumb), BLOCK_WIDTH);
    }

    #[test]
    fn the_last_level_reaches_the_end_of_the_track() {
        let meter = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(METER_HEIGHT)));
        assert_eq!(
            at_x(meter, px(300. - EDGE), &Effort::ALL),
            Effort::Ultracode.stop()
        );
        assert_eq!(at_x(meter, px(EDGE), &Effort::ALL), Effort::Low.stop());
    }

    #[test]
    fn a_typed_color_needs_six_hex_digits() {
        assert_eq!(parse_hex("#61AFEF"), Some(0x61AFEF));
        assert_eq!(parse_hex(" c678dd "), Some(0xC678DD));
        assert_eq!(parse_hex("#61AFE"), None);
        assert_eq!(parse_hex("#61AFEG"), None);
        assert_eq!(parse_hex("+61AFEF"), None);
    }

    #[test]
    fn at_x_guards_zero_width_and_single_level_against_nan() {
        let collapsed = Bounds::new(point(px(0.), px(0.)), size(px(0.), px(METER_HEIGHT)));
        assert_eq!(at_x(collapsed, px(50.), &Effort::ALL), 1.);
        let wide = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(METER_HEIGHT)));
        assert_eq!(at_x(wide, px(100.), &[Effort::Low]), 1.);
        assert_eq!(at_x(wide, px(100.), &[]), 1.);
    }
}
