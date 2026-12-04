//! The colors the window is drawn in, taken from the theme the user picked. Every view reads them through these
//! functions, so changing the theme recolors the whole window on its next frame.

use std::cell::Cell;

use gpui::{Rgba, WindowBackgroundAppearance, rgb};

pub(crate) const UI_FONT: &str = "Inter";
pub(crate) const MONO_FONT: &str = "JetBrains Mono";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Appearance {
    Light,
    Dark,
}

/// Whether the window is glass that shows the desktop blurred behind it, clear glass that shows it sharp everywhere
/// but the sidebar, or filled with the theme's color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Glass {
    #[default]
    SeeThrough,
    Clear,
    Solid,
}

impl Glass {
    pub(crate) const ALL: [Self; 3] = [Self::SeeThrough, Self::Clear, Self::Solid];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SeeThrough => "See-through",
            Self::Clear => "Clear",
            Self::Solid => "Solid",
        }
    }
}

/// The colors a theme gives the window. The rest of the window's colors are worked out from these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    pub(crate) appearance: Appearance,
    pub(crate) background: Rgba,
    pub(crate) panel: Rgba,
    pub(crate) text: Rgba,
    pub(crate) text_soft: Rgba,
    pub(crate) text_muted: Rgba,
    pub(crate) text_faint: Rgba,
    pub(crate) accent: Rgba,
}

impl Palette {
    /// A palette from a theme's four main colors, with the quieter text shades mixed toward the background.
    pub(crate) fn new(
        appearance: Appearance,
        background: Rgba,
        panel: Rgba,
        text: Rgba,
        accent: Rgba,
    ) -> Self {
        Self {
            appearance,
            background: opaque(background),
            panel: opaque(panel),
            text: opaque(text),
            text_soft: mix(text, background, 0.14),
            text_muted: mix(text, background, 0.42),
            text_faint: mix(text, background, 0.62),
            accent: opaque(accent),
        }
    }

    pub(crate) const KRATOS_DARK: Self = Self {
        appearance: Appearance::Dark,
        background: hex(0x0A0A09),
        panel: hex(0x181816),
        text: hex(0xE8E3D6),
        text_soft: hex(0xC9C3B4),
        text_muted: hex(0x8A8478),
        text_faint: hex(0x5C584F),
        accent: hex(0xFFB000),
    };

    pub(crate) const KRATOS_LIGHT: Self = Self {
        appearance: Appearance::Light,
        background: hex(0xF1EEE6),
        panel: hex(0xFBFAF6),
        text: hex(0x22201B),
        text_soft: hex(0x46423A),
        text_muted: hex(0x7A7468),
        text_faint: hex(0xA39D90),
        accent: hex(0xB57A00),
    };

    /// White over a dark theme and black over a light one, at `alpha`: hovers, hairlines and washes.
    pub(crate) fn ink(&self, alpha: f32) -> Rgba {
        let level = match self.appearance {
            Appearance::Dark => 1.,
            Appearance::Light => 0.,
        };
        Rgba {
            r: level,
            g: level,
            b: level,
            a: alpha,
        }
    }

    pub(crate) fn glass_rim(&self) -> Rgba {
        self.ink(0.12)
    }

    pub(crate) fn divider(&self) -> Rgba {
        self.ink(0.07)
    }

    /// The palette with its quieter text lifted toward the main text until each shade reads over a dim desktop. Clear
    /// glass puts nothing behind the text, and a mid gray matches too many desktops to read.
    fn on_clear_glass(self) -> Self {
        let desktop = mix(self.background, self.ink(1.), CLEAR_DESKTOP);
        let lift = |shade: Rgba, min_contrast: f32| {
            (0..=20)
                .map(|step| mix(shade, self.text, step as f32 / 20.))
                .find(|&lifted| contrast(lifted, desktop) >= min_contrast)
                .unwrap_or(self.text)
        };
        Self {
            text_soft: lift(self.text_soft, 4.5),
            text_muted: lift(self.text_muted, 4.5),
            text_faint: lift(self.text_faint, 3.),
            ..self
        }
    }
}

/// How far from the theme's background toward the far end the desktop behind clear glass is taken to be: a dim
/// desktop for a dark theme and a pale one for a light theme.
const CLEAR_DESKTOP: f32 = 0.25;

thread_local! {
    static CURRENT: Cell<Palette> = const { Cell::new(Palette::KRATOS_DARK) };
    static GLASS: Cell<Glass> = const { Cell::new(Glass::SeeThrough) };
}

pub(crate) fn set(palette: Palette, glass: Glass) {
    CURRENT.set(match glass {
        Glass::Clear => palette.on_clear_glass(),
        Glass::SeeThrough | Glass::Solid => palette,
    });
    GLASS.set(glass);
}

pub(crate) fn current() -> Palette {
    CURRENT.get()
}

pub(crate) fn window() -> Rgba {
    current().background
}

// How much of the blur each kind of glass covers, from Zeron's frosted glass on zui: the window's tint over the
// desktop the system blurs, the main panel's over that tint, and the tints of floating and in-panel cards over the
// blur they paint.
const WINDOW_TINT: f32 = 0.8;
const PANEL_TINT: f32 = 0.4;
const FLOATING_TINT: f32 = 0.5;
const CARD_TINT: f32 = 0.4;

fn see_through(color: Rgba, alpha: f32) -> Rgba {
    match GLASS.get() {
        Glass::Solid => opaque(color),
        Glass::SeeThrough => with_alpha(color, alpha),
        Glass::Clear => with_alpha(color, 0.),
    }
}

/// `color` covering at least `alpha` of the glass, and more when that leaves the text hard to read over the worst
/// desktop for the theme: white behind a dark theme, black behind a light one. Clear glass leaves it out.
fn legible(color: Rgba, alpha: f32) -> Rgba {
    match GLASS.get() {
        Glass::Clear => with_alpha(color, 0.),
        Glass::SeeThrough | Glass::Solid => readable(color, alpha),
    }
}

/// `color` covering enough of the glass to read on whatever the desktop shows, even when the window is clear.
fn readable(color: Rgba, alpha: f32) -> Rgba {
    if GLASS.get() == Glass::Solid {
        return opaque(color);
    }
    let palette = current();
    let worst = palette.ink(1.);
    let covering = (0..=20)
        .map(|step| alpha + (1. - alpha) * step as f32 / 20.)
        .find(|&cover| {
            let under = mix(worst, color, cover);
            contrast(palette.text, under) >= 4.5 && contrast(palette.text_muted, under) >= 3.
        })
        .unwrap_or(1.);
    with_alpha(color, covering)
}

/// What the system shows behind the window: the desktop blurred, or sharp when the glass is clear.
pub(crate) fn backdrop() -> WindowBackgroundAppearance {
    match GLASS.get() {
        Glass::Clear => WindowBackgroundAppearance::Transparent,
        Glass::SeeThrough | Glass::Solid => WindowBackgroundAppearance::Blurred,
    }
}

/// Whether frosted surfaces blur what is behind them. Clear glass blurs nothing.
pub(crate) fn blurs() -> bool {
    GLASS.get() != Glass::Clear
}

/// The window's tint over the desktop the system blurs behind it, which the title bar and the sidebar sit on.
pub(crate) fn chrome_glass() -> Rgba {
    legible(current().background, WINDOW_TINT)
}

/// The sidebar's own tint, which it needs only when the rest of the window is clear.
pub(crate) fn rail() -> Rgba {
    match GLASS.get() {
        Glass::Clear => readable(current().background, WINDOW_TINT),
        Glass::SeeThrough | Glass::Solid => with_alpha(current().background, 0.),
    }
}

/// The home panel's fill behind its picture: the theme's background, unless the glass is clear.
pub(crate) fn backing() -> Rgba {
    see_through(current().background, 1.)
}

/// The main panel's tint, over the window's.
pub(crate) fn glass() -> Rgba {
    see_through(current().panel, PANEL_TINT)
}

/// The fill of a floating card (a menu, the palette, a popover) over the blur it paints.
pub(crate) fn floating() -> Rgba {
    readable(current().panel, FLOATING_TINT)
}

/// The fill of a card inside the main panel over the blur it paints.
pub(crate) fn card() -> Rgba {
    legible(current().panel, CARD_TINT)
}

pub(crate) fn glass_rim() -> Rgba {
    current().glass_rim()
}

pub(crate) fn divider() -> Rgba {
    current().divider()
}

pub(crate) fn on_glass() -> Rgba {
    ink(0.06)
}

pub(crate) fn hover() -> Rgba {
    ink(0.07)
}

pub(crate) fn ink(alpha: f32) -> Rgba {
    current().ink(alpha)
}

/// The theme's panel color at `alpha`: the fill of menus, popovers and floating cards.
pub(crate) fn surface(alpha: f32) -> Rgba {
    see_through(current().panel, alpha)
}

/// The fill under code and command output, a step darker than the panel. Clear glass keeps it, covering enough to
/// read over any desktop, since code and terminal colors cannot be lifted the way the theme's text is.
pub(crate) fn well(alpha: f32) -> Rgba {
    let palette = current();
    let darken = match palette.appearance {
        Appearance::Dark => 0.35,
        Appearance::Light => 0.04,
    };
    let color = mix(palette.panel, hex(0x000000), darken);
    match GLASS.get() {
        Glass::Clear => readable(color, alpha),
        Glass::SeeThrough | Glass::Solid => with_alpha(color, alpha),
    }
}

pub(crate) fn text() -> Rgba {
    current().text
}

pub(crate) fn text_soft() -> Rgba {
    current().text_soft
}

pub(crate) fn text_muted() -> Rgba {
    current().text_muted
}

pub(crate) fn text_faint() -> Rgba {
    current().text_faint
}

pub(crate) fn badge() -> Rgba {
    let palette = current();
    mix(palette.panel, palette.accent, 0.02)
}

pub(crate) fn badge_border() -> Rgba {
    let palette = current();
    mix(palette.panel, palette.accent, 0.15)
}

pub(crate) fn accent() -> Rgba {
    current().accent
}

/// Text with a dimmer line marking a rule or a fold, between the faint text and the background.
pub(crate) fn rule() -> Rgba {
    let palette = current();
    mix(palette.text_faint, palette.background, 0.45)
}

pub(crate) fn close_hover() -> Rgba {
    rgb(0xC42B1C)
}

/// Claude's brand orange, which its mark keeps whatever the theme.
pub(crate) fn claude_brand() -> Rgba {
    rgb(0xD97757)
}

/// `dark` on a dark theme and `light` on a light one: a status color made dark enough to read on a light window.
pub(crate) fn dark_or_light(dark: u32, light: u32) -> Rgba {
    match current().appearance {
        Appearance::Dark => rgb(dark),
        Appearance::Light => rgb(light),
    }
}

pub(crate) fn green() -> Rgba {
    dark_or_light(0x7FD18B, 0x2E8540)
}

pub(crate) fn coral() -> Rgba {
    dark_or_light(0xF08A6C, 0xC2502F)
}

pub(crate) const fn hex(color: u32) -> Rgba {
    Rgba {
        r: ((color >> 16) & 0xFF) as f32 / 255.,
        g: ((color >> 8) & 0xFF) as f32 / 255.,
        b: (color & 0xFF) as f32 / 255.,
        a: 1.,
    }
}

pub(crate) fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

fn opaque(color: Rgba) -> Rgba {
    with_alpha(color, 1.)
}

/// The WCAG contrast ratio between two opaque colors, from 1 (the same) to 21 (black on white).
fn contrast(one: Rgba, other: Rgba) -> f32 {
    let luminance = |color: Rgba| {
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// `from` moved `amount` of the way to `to`.
pub(crate) fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    let step = |a: f32, b: f32| a + (b - a) * amount;
    Rgba {
        r: step(from.r, to.r),
        g: step(from.g, to.g),
        b: step(from.b, to.b),
        a: 1.,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_glass_empties_every_surface_but_the_sidebar_and_menus() {
        set(Palette::KRATOS_DARK, Glass::Clear);
        assert_eq!(glass().a, 0.);
        assert_eq!(card().a, 0.);
        assert_eq!(chrome_glass().a, 0.);
        assert_eq!(backing().a, 0.);
        assert!(rail().a >= WINDOW_TINT, "the sidebar keeps its tint");
        assert!(floating().a >= FLOATING_TINT, "menus stay readable");
        assert_eq!(backdrop(), WindowBackgroundAppearance::Transparent);
        assert!(!blurs());

        set(Palette::KRATOS_DARK, Glass::SeeThrough);
        assert_eq!(rail().a, 0., "the window's tint already covers the sidebar");
        assert!(chrome_glass().a >= WINDOW_TINT);
        assert_eq!(backdrop(), WindowBackgroundAppearance::Blurred);
        assert!(blurs());
    }

    #[test]
    fn clear_glass_lifts_every_text_shade_to_read_over_a_dim_desktop() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            let desktop = mix(palette.background, palette.ink(1.), CLEAR_DESKTOP);
            set(palette, Glass::Clear);
            let clear = current();
            assert!(contrast(clear.text_soft, desktop) >= 4.5);
            assert!(contrast(clear.text_muted, desktop) >= 4.5);
            assert!(contrast(clear.text_faint, desktop) >= 3.);
            assert!(
                contrast(clear.text_muted, clear.text) < contrast(clear.text_faint, clear.text),
                "{:?} faint text stays quieter than muted text",
                palette.appearance
            );
            set(palette, Glass::SeeThrough);
            assert_eq!(
                current(),
                palette,
                "see-through glass keeps the theme's own shades"
            );
        }
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn code_wells_under_clear_glass_cover_enough_to_read_over_a_bright_desktop() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            set(palette, Glass::Clear);
            let fill = well(0.6);
            let over_worst = mix(palette.ink(1.), opaque(fill), fill.a);
            assert!(
                contrast(current().text, over_worst) >= 4.5,
                "{:?} well covers {}",
                palette.appearance,
                fill.a
            );
            set(palette, Glass::SeeThrough);
            assert_eq!(
                well(0.6).a,
                0.6,
                "over the blur the well keeps its own cover"
            );
        }
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn hairlines_are_white_on_dark_themes_and_black_on_light_ones() {
        assert_eq!(Palette::KRATOS_DARK.ink(0.5).r, 1.);
        assert_eq!(Palette::KRATOS_LIGHT.ink(0.5).r, 0.);
    }

    #[test]
    fn the_window_glass_shows_the_desktop_yet_keeps_text_readable_over_any_desktop() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            set(palette, Glass::SeeThrough);
            let tint = chrome_glass();
            assert!(
                (WINDOW_TINT..1.).contains(&tint.a),
                "{:?} glass covers {}",
                palette.appearance,
                tint.a
            );
            let worst = mix(palette.ink(1.), opaque(tint), tint.a);
            assert!(contrast(palette.text, worst) >= 4.5);
            assert!(contrast(palette.text_muted, worst) >= 3.);
            set(palette, Glass::Solid);
            assert_eq!(chrome_glass().a, 1., "solid glass hides the desktop");
        }
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn glass_covers_more_where_its_text_would_wash_out() {
        let washed = Palette {
            text_muted: hex(0x3A3A3A),
            ..Palette::KRATOS_DARK
        };
        set(washed, Glass::SeeThrough);
        assert!(card().a > CARD_TINT, "card covers {}", card().a);
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn contrast_runs_from_one_for_a_color_with_itself_to_twenty_one_for_black_on_white() {
        assert!((contrast(hex(0x777777), hex(0x777777)) - 1.).abs() < 1e-4);
        assert!((contrast(hex(0x000000), hex(0xFFFFFF)) - 21.).abs() < 1e-3);
    }

    #[test]
    fn quieter_text_moves_toward_the_background() {
        let palette = Palette::new(
            Appearance::Light,
            hex(0xFFFFFF),
            hex(0xF0F0F0),
            hex(0x000000),
            hex(0x0969DA),
        );
        assert!(palette.text_soft.r < palette.text_muted.r);
        assert!(palette.text_muted.r < palette.text_faint.r);
        assert!(palette.text_faint.r < 1.);
    }
}
