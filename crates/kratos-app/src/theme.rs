//! The Phosphor palette: amber on near-black, with glass over the wallpaper.

use gpui::{Rgba, rgb, rgba};

pub(crate) const UI_FONT: &str = "Inter";
pub(crate) const MONO_FONT: &str = "JetBrains Mono";

pub(crate) fn window() -> Rgba {
    rgb(0x0A0A09)
}

/// The frame around the main panel (title bar, sidebar, margins): a dark tint over the system's blur of what is behind
/// the window, so the desktop shows through as soft light without its detail.
pub(crate) fn chrome_glass() -> Rgba {
    rgba(0x0A0A09A6)
}

pub(crate) fn divider() -> Rgba {
    rgba(0xFFFFFF12)
}

/// The fill of the glass surfaces, the composer and the sidebar: translucent, so what is behind them shows through.
pub(crate) fn glass() -> Rgba {
    rgba(0x18181691)
}

/// A hairline rim that catches the light along a glass edge.
pub(crate) fn glass_rim() -> Rgba {
    rgba(0xFFFFFF1F)
}

/// A control resting on glass: a pill or a round button.
pub(crate) fn on_glass() -> Rgba {
    rgba(0xFFFFFF0F)
}

pub(crate) fn text() -> Rgba {
    rgb(0xE8E3D6)
}

pub(crate) fn text_soft() -> Rgba {
    rgb(0xC9C3B4)
}

pub(crate) fn text_muted() -> Rgba {
    rgb(0x8A8478)
}

pub(crate) fn text_faint() -> Rgba {
    rgb(0x5C584F)
}

pub(crate) fn badge() -> Rgba {
    rgb(0x1C1A15)
}

pub(crate) fn badge_border() -> Rgba {
    rgb(0x3A3426)
}

/// The tint under the pointer or the selected row, on glass.
pub(crate) fn hover() -> Rgba {
    rgba(0xFFFFFF12)
}

pub(crate) fn close_hover() -> Rgba {
    rgb(0xC42B1C)
}

pub(crate) fn amber() -> Rgba {
    rgb(0xFFB000)
}

/// Claude's brand orange, which its mark keeps whatever the theme.
pub(crate) fn claude_brand() -> Rgba {
    rgb(0xD97757)
}

pub(crate) fn green() -> Rgba {
    rgb(0x7FD18B)
}

pub(crate) fn coral() -> Rgba {
    rgb(0xF08A6C)
}
