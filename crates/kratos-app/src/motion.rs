//! Motion that follows the screen's own frames: a drawing that moves asks for the next frame each time it paints, so
//! it runs at the display's refresh rate while it is on screen and stops the moment it is not.

use std::{sync::OnceLock, time::Instant};

use gpui::Window;

/// Seconds since the first moving drawing, as of this frame, and a request to paint the next one.
pub(crate) fn frame(window: &mut Window) -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    window.request_animation_frame();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}
