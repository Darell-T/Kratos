//! The animation geometry of [gpui-thinking-orbs](https://github.com/FrancoEscob/gpui-thinking-orbs), a GPUI port of
//! [thinking-orbs](https://orbs.jakubantalik.com/) by Jakub Antalik. Only this file is Kratos's; see README.md. It
//! exports what upstream's `lib.rs` does, less the GPUI widget and painter.

mod engine;
mod presets;
mod types;

pub use engine::{
    base_profile, draw_mode, draw_mode_into, make_proj, sanitize_mode_opts, sanitize_size,
    scale_counts, scale_radii, sort_dots, Dot, Frame, Line, ModeOpts, Proj, MAX_ICON_D,
    MAX_MORPH_DOTS, MAX_NODE_N, MAX_SIZE, MIN_SIZE,
};
pub use presets::{resolve_preset, Resolved};
pub use types::{ModeKey, OrbSize, OrbState, OrbTheme};
