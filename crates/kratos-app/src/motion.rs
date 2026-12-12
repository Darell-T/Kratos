use std::{
    cell::Cell,
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationElement, AnimationExt as _, DispatchPhase, Div, ElementId, HitboxBehavior,
    IntoElement, ParentElement, ScrollHandle, ScrollWheelEvent, Styled, Window, canvas, div,
    ease_in_out, ease_out_quint, point, px,
};

pub(crate) fn frame(window: &mut Window) -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    window.request_animation_frame();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}

const PANEL_DURATION: Duration = Duration::from_millis(200);
pub(crate) const SCREEN_ENTER_DURATION: Duration = Duration::from_millis(420);
pub(crate) const SCREEN_ENTER_OFFSET_Y: f32 = 4.;
pub(crate) const QUICK_DURATION: Duration = Duration::from_millis(150);
pub(crate) const HOVER: Duration = Duration::from_millis(120);

pub(crate) fn appear(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease_out_quint())
}

const RISE_DURATION: Duration = Duration::from_millis(240);
const RISE_STAGGER: Duration = Duration::from_millis(28);
const RISE_OFFSET_Y: f32 = 6.;
const RISE_MAX_ORDER: u32 = 8;

pub(crate) fn rise_in<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    order: usize,
) -> AnimationElement<E> {
    let delay = RISE_STAGGER * (order as u32).min(RISE_MAX_ORDER);
    let total = RISE_DURATION + delay;
    let lead = delay.as_secs_f32() / total.as_secs_f32();
    element.with_animation(id, Animation::new(total), move |element, elapsed| {
        let shown = ease_out_quint()(((elapsed - lead) / (1. - lead)).clamp(0., 1.));
        element.opacity(shown).top(px(RISE_OFFSET_Y * (1. - shown)))
    })
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Presence {
    visible: bool,
    started_at: Instant,
}

impl Presence {
    pub(crate) fn new(visible: bool) -> Self {
        let now = Instant::now();
        Self {
            visible,
            started_at: now.checked_sub(PANEL_DURATION).unwrap_or(now),
        }
    }

    pub(crate) fn is_visible(self) -> bool {
        self.visible
    }

    pub(crate) fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        let now = Instant::now();
        let elapsed_ratio = self.elapsed_ratio(now);
        self.visible = visible;
        let offset = PANEL_DURATION.mul_f32(1. - elapsed_ratio);
        self.started_at = now.checked_sub(offset).unwrap_or(now);
    }

    fn elapsed_ratio(self, now: Instant) -> f32 {
        (now.duration_since(self.started_at).as_secs_f32() / PANEL_DURATION.as_secs_f32()).min(1.)
    }

    pub(crate) fn progress(self, window: &mut Window) -> f32 {
        let ratio = self.elapsed_ratio(Instant::now());
        if ratio < 1. {
            window.request_animation_frame();
        }
        let eased = ease_in_out(ratio);
        if self.visible { eased } else { 1. - eased }
    }
}

const SCROLL_DECAY_RATE: f32 = 18.;

#[derive(Clone)]
pub(crate) struct Glide {
    pub(crate) handle: ScrollHandle,
    target_y: Rc<Cell<Option<f32>>>,
    last_frame: Rc<Cell<Option<Instant>>>,
}

impl Glide {
    pub(crate) fn new() -> Self {
        Self {
            handle: ScrollHandle::new(),
            target_y: Rc::default(),
            last_frame: Rc::default(),
        }
    }

    pub(crate) fn scroll_to_bottom(&self) {
        self.target_y.set(None);
        self.handle.scroll_to_bottom();
    }

    pub(crate) fn jump_to(&self, y: f32) {
        self.target_y.set(None);
        self.handle.set_offset(point(px(0.), px(-y)));
    }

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

    fn scroll_by(&self, delta_y: f32) {
        let current = self
            .target_y
            .get()
            .unwrap_or_else(|| f32::from(self.handle.offset().y));
        self.set_target_y(current + delta_y);
    }

    fn set_target_y(&self, target_y: f32) {
        let min_offset = -f32::from(self.handle.max_offset().y);
        self.target_y
            .set(Some(target_y.clamp(min_offset.min(0.), 0.)));
    }

    pub(crate) fn reveal(&self, top: f32, bottom: f32) {
        let offset_y = self
            .target_y
            .get()
            .unwrap_or_else(|| f32::from(self.handle.offset().y));
        let viewport_height = f32::from(self.handle.bounds().size.height);
        if let Some(target_y) = reveal_offset(offset_y, viewport_height, top, bottom) {
            self.set_target_y(target_y);
        }
    }

    fn step(&self, window: &mut Window) {
        let Some(target_y) = self.target_y.get() else {
            return;
        };
        let now = Instant::now();
        let dt_secs = self.last_frame.get().map_or(1. / 60., |last| {
            now.duration_since(last).as_secs_f32().min(0.05)
        });
        let offset = self.handle.offset();
        let next_y = smooth_step(f32::from(offset.y), target_y, dt_secs);
        if next_y == target_y {
            self.target_y.set(None);
            self.last_frame.set(None);
        } else {
            self.last_frame.set(Some(now));
            window.request_animation_frame();
        }
        self.handle.set_offset(point(offset.x, px(next_y)));
    }

    pub(crate) fn wheel(&self) -> impl IntoElement + use<> {
        let glide = self.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                glide.step(window);
                let line_height = window.line_height();
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    let delta = event.delta.pixel_delta(line_height);
                    let is_vertical = delta.y.abs() >= delta.x.abs();
                    if phase == DispatchPhase::Capture
                        && is_vertical
                        && hitbox.should_handle_scroll(window)
                    {
                        glide.scroll_by(f32::from(delta.y));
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

fn reveal_offset(offset_y: f32, viewport_height: f32, top: f32, bottom: f32) -> Option<f32> {
    if top < -offset_y {
        Some(-top)
    } else if bottom > viewport_height - offset_y {
        Some(viewport_height - bottom)
    } else {
        None
    }
}

fn smooth_step(from: f32, to: f32, dt_secs: f32) -> f32 {
    let next = from + (to - from) * (1. - (-SCROLL_DECAY_RATE * dt_secs).exp());
    if (to - next).abs() < 0.5 { to } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glide_converges_consistently_across_frame_rates() {
        let mut at_60 = 0.;
        for _ in 0..6 {
            at_60 = smooth_step(at_60, -300., 1. / 60.);
        }
        let mut at_120 = 0.;
        for _ in 0..12 {
            at_120 = smooth_step(at_120, -300., 1. / 120.);
        }
        assert!(
            (at_60 - at_120).abs() < 0.5,
            "{at_60} at 60 fps, {at_120} at 120"
        );
        assert!(at_60 > -300. && at_60 < -250., "{at_60}");
        assert_eq!(smooth_step(-299.8, -300., 1. / 60.), -300.);
    }

    #[test]
    fn reveal_moves_only_when_item_is_outside_viewport() {
        assert_eq!(reveal_offset(0., 400., 100., 136.), None);
        assert_eq!(reveal_offset(0., 400., 380., 416.), Some(-16.));
        assert_eq!(reveal_offset(-200., 400., 100., 136.), Some(-100.));
    }

    #[test]
    fn presence_settles_and_reverses_without_jumping() {
        let mut presence = Presence::new(true);
        assert_eq!(presence.elapsed_ratio(Instant::now()), 1.);
        let now = Instant::now();
        presence.started_at = now - PANEL_DURATION.mul_f32(0.3);
        presence.visible = true;
        let before = ease_in_out(presence.elapsed_ratio(now));
        presence.set_visible(false);
        let after = 1. - ease_in_out(presence.elapsed_ratio(Instant::now()));
        assert!((before - after).abs() < 0.05, "{before} then {after}");
        presence.set_visible(false);
        assert!(!presence.visible);
    }
}
