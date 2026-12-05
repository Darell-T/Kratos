//! Motion that follows the screen's own frames: a drawing that moves asks for the next frame each time it paints, so
//! it runs at the display's refresh rate while it is on screen and stops the moment it is not.

use std::{
    cell::Cell,
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    Animation, DispatchPhase, Div, HitboxBehavior, IntoElement, ParentElement, ScrollHandle,
    ScrollWheelEvent, Styled, Window, canvas, div, ease_in_out, ease_out_quint, point, px,
};

/// Seconds since the first moving drawing, as of this frame, and a request to paint the next one.
pub(crate) fn frame(window: &mut Window) -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    window.request_animation_frame();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// How long a panel takes to slide in or out.
pub(crate) const PANEL: Duration = Duration::from_millis(200);
/// How long a screen takes to settle in when a tab goes to it, and how far it rises as it does.
pub(crate) const ENTER: Duration = Duration::from_millis(420);
pub(crate) const ENTER_RISE: f32 = 4.;
/// How long a menu or a screen takes to fade in.
pub(crate) const QUICK: Duration = Duration::from_millis(150);

/// An animation that eases in and out over `duration`, for things that appear once.
pub(crate) fn appear(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease_out_quint())
}

/// Something that comes and goes smoothly, such as the sidebar: how far in it is eases from 0 (gone) to 1 (there)
/// and back, turning around part way when it changes its mind.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Presence {
    shown: bool,
    /// When it would have started moving toward `shown` to be where it is now.
    since: Instant,
}

impl Presence {
    /// Already settled where `shown` says, so the window does not open with things sliding in.
    pub(crate) fn new(shown: bool) -> Self {
        Self {
            shown,
            since: Instant::now() - PANEL,
        }
    }

    /// Where it is heading: there or gone.
    pub(crate) fn shown(self) -> bool {
        self.shown
    }

    /// Heads toward `shown` from wherever it is now.
    pub(crate) fn follow(&mut self, shown: bool) {
        if shown == self.shown {
            return;
        }
        let now = Instant::now();
        let done = self.done(now);
        self.shown = shown;
        self.since = now - PANEL.mul_f32(1. - done);
    }

    /// How far along its way toward `shown` it is, from 0 to 1.
    fn done(self, now: Instant) -> f32 {
        (now.duration_since(self.since).as_secs_f32() / PANEL.as_secs_f32()).min(1.)
    }

    /// How far in it is, from 0 to 1, asking for the next frame while it moves. Ease in and out is the same forward
    /// and back, so turning around part way does not jump.
    pub(crate) fn amount(self, window: &mut Window) -> f32 {
        let done = self.done(Instant::now());
        if done < 1. {
            window.request_animation_frame();
        }
        let eased = ease_in_out(done);
        if self.shown { eased } else { 1. - eased }
    }
}

/// How quickly a gliding list closes on where it is heading: the share of the way left that it covers is
/// `1 - e^(-RATE * seconds)`, so it settles in about a sixth of a second at any frame rate.
const RATE: f32 = 18.;

/// A scrolling list that glides to where the wheel or the keyboard sends it instead of jumping there. Clones share the
/// one list. The list tracks `handle`, and `wheel` lies over it to catch the wheel.
#[derive(Clone)]
pub(crate) struct Glide {
    pub(crate) handle: ScrollHandle,
    /// The scroll offset it is heading to while it moves: 0 at the top, more negative further down.
    to: Rc<Cell<Option<f32>>>,
    /// When the last frame moved it, while it moves.
    last: Rc<Cell<Option<Instant>>>,
}

impl Glide {
    pub(crate) fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            to: Rc::default(),
            last: Rc::default(),
        }
    }

    /// Jumps straight to the bottom, dropping any glide on its way somewhere else.
    pub(crate) fn scroll_to_bottom(&self) {
        self.to.set(None);
        self.handle.scroll_to_bottom();
    }

    /// Jumps straight to `y` pixels down from the top, dropping any glide on its way somewhere else.
    pub(crate) fn jump_to(&self, y: f32) {
        self.to.set(None);
        self.handle.set_offset(point(px(0.), px(-y)));
    }

    /// `list`, which tracks `handle`, with the layer that makes the wheel glide it laid over it.
    pub(crate) fn over(&self, list: impl IntoElement) -> Div {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(list)
            .child(self.wheel())
    }

    /// Heads `by` pixels further from wherever it was already heading, within the list.
    fn by(&self, by: f32) {
        let from = self
            .to
            .get()
            .unwrap_or_else(|| f32::from(self.handle.offset().y));
        self.head_to(from + by);
    }

    fn head_to(&self, to: f32) {
        let lowest = -f32::from(self.handle.max_offset().y);
        self.to.set(Some(to.clamp(lowest.min(0.), 0.)));
    }

    /// Glides just far enough to show the stretch from `top` to `bottom`, measured from the top of the list.
    pub(crate) fn reveal(&self, top: f32, bottom: f32) {
        let at = self
            .to
            .get()
            .unwrap_or_else(|| f32::from(self.handle.offset().y));
        let height = f32::from(self.handle.bounds().size.height);
        if let Some(to) = to_show(at, height, top, bottom) {
            self.head_to(to);
        }
    }

    /// Moves one frame's worth toward where it is heading, asking for the next frame until it gets there.
    fn step(&self, window: &mut Window) {
        let Some(to) = self.to.get() else {
            return;
        };
        let now = Instant::now();
        let seconds = self.last.get().map_or(1. / 60., |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        let offset = self.handle.offset();
        let next = toward(f32::from(offset.y), to, seconds);
        if next == to {
            self.to.set(None);
            self.last.set(None);
        } else {
            self.last.set(Some(now));
            window.request_animation_frame();
        }
        self.handle.set_offset(point(offset.x, px(next)));
    }

    /// A layer to put over the list, the same size: it takes the wheel from the list's own instant scrolling and
    /// glides instead. Anything in front that blocks the mouse, such as a menu, keeps the wheel for itself.
    pub(crate) fn wheel(&self) -> impl IntoElement + use<> {
        let glide = self.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                glide.step(window);
                let line = window.line_height();
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    let delta = event.delta.pixel_delta(line);
                    // A sideways scroll goes on to whatever inside scrolls sideways, such as long lines of code.
                    let upright = delta.y.abs() >= delta.x.abs();
                    if phase == DispatchPhase::Capture
                        && upright
                        && hitbox.should_handle_scroll(window)
                    {
                        glide.by(f32::from(delta.y));
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// Where a list at offset `at` (negative further down), showing `height` pixels, would go to show the stretch from
/// `top` to `bottom`: `None` when it already shows all of it.
fn to_show(at: f32, height: f32, top: f32, bottom: f32) -> Option<f32> {
    if top < -at {
        Some(-top)
    } else if bottom > height - at {
        Some(height - bottom)
    } else {
        None
    }
}

/// One frame of `seconds` gliding from `from` toward `to`, landing on it once within half a pixel.
fn toward(from: f32, to: f32, seconds: f32) -> f32 {
    let next = from + (to - from) * (1. - (-RATE * seconds).exp());
    if (to - next).abs() < 0.5 { to } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glide_closes_in_at_any_frame_rate_and_lands_exactly() {
        let mut at_60 = 0.;
        for _ in 0..6 {
            at_60 = toward(at_60, -300., 1. / 60.);
        }
        let mut at_120 = 0.;
        for _ in 0..12 {
            at_120 = toward(at_120, -300., 1. / 120.);
        }
        assert!(
            (at_60 - at_120).abs() < 0.5,
            "{at_60} at 60 fps, {at_120} at 120"
        );
        assert!(
            at_60 > -300. && at_60 < -250.,
            "most of the way in a tenth of a second: {at_60}"
        );
        assert_eq!(toward(-299.8, -300., 1. / 60.), -300.);
    }

    #[test]
    fn revealing_moves_only_as_far_as_it_must() {
        assert_eq!(to_show(0., 400., 100., 136.), None, "already in view");
        assert_eq!(to_show(0., 400., 380., 416.), Some(-16.), "just below");
        assert_eq!(to_show(-200., 400., 100., 136.), Some(-100.), "above");
    }

    #[test]
    fn a_presence_settles_and_turns_around_without_jumping() {
        let mut sidebar = Presence::new(true);
        assert_eq!(sidebar.done(Instant::now()), 1., "starts settled");
        let now = Instant::now();
        sidebar.since = now - PANEL.mul_f32(0.3);
        sidebar.shown = true;
        let before = ease_in_out(sidebar.done(now));
        sidebar.follow(false);
        let after = 1. - ease_in_out(sidebar.done(Instant::now()));
        assert!((before - after).abs() < 0.05, "{before} then {after}");
        sidebar.follow(false);
        assert!(!sidebar.shown);
    }
}
