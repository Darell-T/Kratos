use std::cell::Cell;

use gpui::{
    BoxShadow, Rgba, StyleRefinement, Styled as _, WindowBackgroundAppearance, point, px, rgb,
};

pub(crate) const UI_FONT: &str = "Google Sans Flex";
pub(crate) const MONO_FONT: &str = "JetBrains Mono";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Appearance {
    Light,
    Dark,
}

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
    pub(crate) fn new(
        appearance: Appearance,
        background: Rgba,
        panel: Rgba,
        text: Rgba,
        accent: Rgba,
    ) -> Self {
        let (background, panel, text) = (opaque(background), opaque(panel), opaque(text));
        let backgrounds = [background, panel];
        Self {
            appearance,
            background,
            panel,
            text,
            text_soft: lift_for_contrast(mix(text, background, 0.14), text, &backgrounds, 4.5),
            text_muted: lift_for_contrast(mix(text, background, 0.42), text, &backgrounds, 4.5),
            text_faint: lift_for_contrast(mix(text, background, 0.62), text, &backgrounds, 3.),
            accent: lift_for_contrast(opaque(accent), text, &backgrounds, 3.),
        }
    }

    pub(crate) const KRATOS_DARK: Self = Self {
        appearance: Appearance::Dark,
        background: hex(0x0A0A09),
        panel: hex(0x181816),
        text: hex(0xE8E3D6),
        text_soft: hex(0xC9C3B4),
        text_muted: hex(0x8A8478),
        text_faint: hex(0x6B675D),
        accent: hex(0xFFB000),
    };

    pub(crate) const KRATOS_LIGHT: Self = Self {
        appearance: Appearance::Light,
        background: hex(0xF1EEE6),
        panel: hex(0xFBFAF6),
        text: hex(0x22201B),
        text_soft: hex(0x46423A),
        text_muted: hex(0x6F695D),
        text_faint: hex(0x8C8679),
        accent: hex(0xB57A00),
    };

    fn ink(&self, alpha: f32) -> Rgba {
        let channel = match self.appearance {
            Appearance::Dark => 1.,
            Appearance::Light => 0.,
        };
        Rgba {
            r: channel,
            g: channel,
            b: channel,
            a: alpha,
        }
    }

    fn on_clear_glass(self) -> Self {
        let desktop = [mix(self.background, self.ink(1.), CLEAR_DESKTOP_BLEND)];
        Self {
            text_soft: lift_for_contrast(self.text_soft, self.text, &desktop, 4.5),
            text_muted: lift_for_contrast(self.text_muted, self.text, &desktop, 4.5),
            text_faint: lift_for_contrast(self.text_faint, self.text, &desktop, 3.),
            ..self
        }
    }
}

const CLEAR_DESKTOP_BLEND: f32 = 0.25;
const CLEAR_WELL_MIN_ALPHA: f32 = 0.45;
const CLEAR_TEXT_SURFACE_ALPHA: f32 = 0.9;

thread_local! {
    static CURRENT: Cell<Palette> = const { Cell::new(Palette::KRATOS_DARK) };
    static GLASS: Cell<Glass> = const { Cell::new(Glass::SeeThrough) };
    static DESKTOP: Cell<Option<Rgba>> = const { Cell::new(None) };
}

pub(crate) fn set_desktop(shade: Option<Rgba>) {
    DESKTOP.set(shade);
}

fn desktop_shade() -> Rgba {
    DESKTOP.get().unwrap_or_else(|| {
        let palette = current();
        mix(palette.background, palette.ink(1.), CLEAR_DESKTOP_BLEND)
    })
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

const WINDOW_TINT_ALPHA: f32 = 0.8;
const PANEL_TINT_ALPHA: f32 = 0.4;
const FLOATING_TINT_ALPHA: f32 = 0.5;
const CARD_TINT_ALPHA: f32 = 0.4;

fn translucent(color: Rgba, alpha: f32) -> Rgba {
    match GLASS.get() {
        Glass::Solid => opaque(color),
        Glass::SeeThrough => with_alpha(color, alpha),
        Glass::Clear => with_alpha(color, 0.),
    }
}

fn legible_tint(color: Rgba, alpha: f32) -> Rgba {
    match GLASS.get() {
        Glass::Clear => clear_tint(color),
        Glass::SeeThrough | Glass::Solid => readable_tint(color, alpha),
    }
}

fn clear_tint(color: Rgba) -> Rgba {
    cover_for_contrast(color, 0., desktop_shade())
}

fn readable_tint(color: Rgba, alpha: f32) -> Rgba {
    if GLASS.get() == Glass::Solid {
        return opaque(color);
    }
    cover_for_contrast(color, alpha, current().ink(1.))
}

fn cover_for_contrast(color: Rgba, min_alpha: f32, backdrop: Rgba) -> Rgba {
    let palette = current();
    let alpha = (0..=20)
        .map(|step| min_alpha + (1. - min_alpha) * step as f32 / 20.)
        .find(|&cover| {
            let composite = mix(backdrop, color, cover);
            contrast(palette.text, composite) >= 4.5
                && contrast(palette.text_muted, composite) >= 3.
        })
        .unwrap_or(1.);
    with_alpha(color, alpha)
}

pub(crate) fn backdrop() -> WindowBackgroundAppearance {
    match GLASS.get() {
        Glass::Clear => WindowBackgroundAppearance::Transparent,
        Glass::SeeThrough | Glass::Solid => WindowBackgroundAppearance::Blurred,
    }
}

pub(crate) fn uses_backdrop_blur() -> bool {
    GLASS.get() != Glass::Clear
}

pub(crate) fn chrome_glass() -> Rgba {
    legible_tint(current().background, WINDOW_TINT_ALPHA)
}

pub(crate) fn window_tint() -> Rgba {
    match GLASS.get() {
        Glass::Clear => with_alpha(current().background, 0.),
        Glass::SeeThrough | Glass::Solid => chrome_glass(),
    }
}

pub(crate) fn composer_surface() -> Rgba {
    match GLASS.get() {
        Glass::Clear => floating(),
        Glass::SeeThrough | Glass::Solid => glass(),
    }
}

pub(crate) fn sidebar_tint() -> Rgba {
    match GLASS.get() {
        Glass::Clear => readable_tint(current().background, WINDOW_TINT_ALPHA),
        Glass::SeeThrough | Glass::Solid => with_alpha(current().background, 0.),
    }
}

pub(crate) fn wallpaper_backing() -> Rgba {
    translucent(current().background, 1.)
}

pub(crate) fn glass() -> Rgba {
    match GLASS.get() {
        Glass::Clear => clear_tint(current().panel),
        Glass::SeeThrough | Glass::Solid => translucent(current().panel, PANEL_TINT_ALPHA),
    }
}

pub(crate) fn floating() -> Rgba {
    match GLASS.get() {
        Glass::Clear => readable_tint(current().panel, CLEAR_TEXT_SURFACE_ALPHA),
        Glass::SeeThrough | Glass::Solid => readable_tint(current().panel, FLOATING_TINT_ALPHA),
    }
}

pub(crate) fn card() -> Rgba {
    legible_tint(current().panel, CARD_TINT_ALPHA)
}

pub(crate) fn glass_rim() -> Rgba {
    ink(0.12)
}

pub(crate) fn divider() -> Rgba {
    ink(0.07)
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

pub(crate) fn surface(alpha: f32) -> Rgba {
    match GLASS.get() {
        Glass::Solid => opaque(current().panel),
        Glass::SeeThrough => with_alpha(current().panel, alpha),
        Glass::Clear if alpha >= 1. => opaque(current().panel),
        Glass::Clear => clear_tint(current().panel),
    }
}

pub(crate) fn well(alpha: f32) -> Rgba {
    let palette = current();
    let darken = match palette.appearance {
        Appearance::Dark => 0.35,
        Appearance::Light => 0.04,
    };
    let color = mix(palette.panel, hex(0x000000), darken);
    match GLASS.get() {
        Glass::Clear => cover_for_contrast(color, alpha.min(CLEAR_WELL_MIN_ALPHA), desktop_shade()),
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

pub(crate) fn focus_ring() -> StyleRefinement {
    StyleRefinement::default().shadow(vec![BoxShadow {
        color: accent().into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }])
}

pub(crate) fn rule() -> Rgba {
    let palette = current();
    mix(palette.text_faint, palette.background, 0.45)
}

pub(crate) fn close_hover() -> Rgba {
    rgb(0xC42B1C)
}

pub(crate) fn claude_brand() -> Rgba {
    rgb(0xD97757)
}

pub(crate) fn dark_or_light(dark: u32, light: u32) -> Rgba {
    let palette = current();
    let color = match palette.appearance {
        Appearance::Dark => rgb(dark),
        Appearance::Light => rgb(light),
    };
    lift_for_contrast(
        color,
        palette.text,
        &[palette.background, palette.panel],
        3.,
    )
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

fn lift_for_contrast(shade: Rgba, text: Rgba, backgrounds: &[Rgba], min_contrast: f32) -> Rgba {
    (0..=20)
        .map(|step| mix(shade, text, step as f32 / 20.))
        .find(|&candidate| {
            backgrounds
                .iter()
                .all(|&bg| contrast(candidate, bg) >= min_contrast)
        })
        .unwrap_or(text)
}

fn contrast(first: Rgba, second: Rgba) -> f32 {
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
    let (first, second) = (luminance(first), luminance(second));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

pub(crate) fn blend(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    let amount = amount.clamp(0., 1.);
    let lerp = |a: f32, b: f32| a + (b - a) * amount;
    Rgba {
        r: lerp(from.r, to.r),
        g: lerp(from.g, to.g),
        b: lerp(from.b, to.b),
        a: lerp(from.a, to.a),
    }
}

fn mix(from: Rgba, to: Rgba, amount: f32) -> Rgba {
    opaque(blend(from, to, amount))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_glass_over_a_dark_desktop_empties_every_surface_but_the_sidebar_and_menus() {
        set_desktop(Some(hex(0x101018)));
        set(Palette::KRATOS_DARK, Glass::Clear);
        assert_eq!(glass().a, 0.);
        assert_eq!(card().a, 0.);
        assert_eq!(chrome_glass().a, 0.);
        assert_eq!(window_tint().a, 0.);
        assert_eq!(wallpaper_backing().a, 0.);
        assert!(composer_surface().a >= CLEAR_TEXT_SURFACE_ALPHA);
        assert!(sidebar_tint().a >= WINDOW_TINT_ALPHA);
        assert!(floating().a >= CLEAR_TEXT_SURFACE_ALPHA);
        assert_eq!(backdrop(), WindowBackgroundAppearance::Transparent);
        assert!(!uses_backdrop_blur());

        set(Palette::KRATOS_DARK, Glass::SeeThrough);
        assert_eq!(sidebar_tint().a, 0.);
        assert!(chrome_glass().a >= WINDOW_TINT_ALPHA);
        assert_eq!(backdrop(), WindowBackgroundAppearance::Blurred);
        assert!(uses_backdrop_blur());
        set_desktop(None);
    }

    #[test]
    fn clear_glass_over_a_bright_desktop_tints_just_enough_for_its_text() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            let bright = palette.ink(1.);
            set_desktop(Some(bright));
            set(palette, Glass::Clear);
            for (surface, tint) in [
                ("panel", glass()),
                ("title bar", chrome_glass()),
                ("card", card()),
            ] {
                let under = mix(bright, opaque(tint), tint.a);
                assert!(
                    contrast(current().text_muted, under) >= 3.,
                    "{:?} {surface} covers {}",
                    palette.appearance,
                    tint.a
                );
                assert!(tint.a < 1., "{surface} still shows the desktop");
            }
        }
        set_desktop(None);
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn clear_glass_lifts_every_text_shade_to_read_over_a_dim_desktop() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            let desktop = mix(palette.background, palette.ink(1.), CLEAR_DESKTOP_BLEND);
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
            assert_eq!(current(), palette);
        }
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn code_wells_under_clear_glass_cover_enough_to_read_over_a_bright_desktop() {
        for palette in [Palette::KRATOS_DARK, Palette::KRATOS_LIGHT] {
            set_desktop(Some(palette.ink(1.)));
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
            assert_eq!(well(0.6).a, 0.6);
        }
        set_desktop(None);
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
                (WINDOW_TINT_ALPHA..1.).contains(&tint.a),
                "{:?} glass covers {}",
                palette.appearance,
                tint.a
            );
            let worst = mix(palette.ink(1.), opaque(tint), tint.a);
            assert!(contrast(palette.text, worst) >= 4.5);
            assert!(contrast(palette.text_muted, worst) >= 3.);
            set(palette, Glass::Solid);
            assert_eq!(chrome_glass().a, 1.);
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
        assert!(card().a > CARD_TINT_ALPHA, "card covers {}", card().a);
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

    #[test]
    fn surface_keeps_opaque_controls_visible_under_clear_glass_without_losing_translucent_surfaces()
    {
        set_desktop(Some(hex(0x101018)));
        set(Palette::KRATOS_DARK, Glass::Clear);
        assert_eq!(surface(1.).a, 1.);
        assert_eq!(surface(0.5).a, 0.);
        assert_eq!(wallpaper_backing().a, 0.);

        set(Palette::KRATOS_DARK, Glass::SeeThrough);
        assert_eq!(surface(1.).a, 1.);
        assert_eq!(surface(0.5).a, 0.5);

        set(Palette::KRATOS_DARK, Glass::Solid);
        assert_eq!(surface(1.).a, 1.);
        assert_eq!(surface(0.5).a, 1.);

        set_desktop(None);
        set(Palette::KRATOS_DARK, Glass::SeeThrough);
    }

    #[test]
    fn every_theme_keeps_its_quiet_text_and_accent_readable_on_its_window() {
        for theme in crate::themes::all() {
            let palette = theme.palette;
            for under in [palette.background, palette.panel] {
                let text = contrast(palette.text, under);
                let reads =
                    |color: Rgba, least: f32| contrast(color, under) >= least.min(text) - 0.01;
                assert!(reads(palette.text_muted, 4.5), "{}: muted text", theme.name);
                assert!(reads(palette.text_faint, 3.), "{}: faint text", theme.name);
                assert!(reads(palette.accent, 3.), "{}: accent", theme.name);
            }
        }
    }
}
