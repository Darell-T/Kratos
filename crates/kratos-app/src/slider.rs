use gpui::{
    AnyElement, App, Bounds, DispatchPhase, Global, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Styled, Window, canvas, div, px, relative,
};

use crate::theme;

#[derive(Clone, Copy)]
struct SliderDrag {
    label: &'static str,
    last_value: u8,
}

struct ActiveSlider(Option<SliderDrag>);

impl Global for ActiveSlider {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SliderRange {
    pub(crate) min: u8,
    pub(crate) max: u8,
    pub(crate) step: u8,
}

impl SliderRange {
    fn stops(self) -> Vec<u8> {
        (self.min..=self.max)
            .step_by(self.step.max(1).into())
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn contains_stop(self, value: u8) -> bool {
        value >= self.min
            && value <= self.max
            && (value - self.min).is_multiple_of(self.step.max(1))
    }
}

fn nearest_stop_index(stops: &[u8], value: u8) -> usize {
    stops
        .iter()
        .enumerate()
        .min_by_key(|(_, stop)| stop.abs_diff(value))
        .map_or(0, |(index, _)| index)
}

fn stop_at_x(bounds: Bounds<Pixels>, x: Pixels, stops: &[u8]) -> u8 {
    if stops.is_empty() {
        return 0;
    }
    let width = f32::from(bounds.size.width);
    if width <= 0. {
        return stops[0];
    }
    let ratio = (f32::from(x - bounds.left()) / width).clamp(0., 1.);
    let index = ((ratio * stops.len() as f32).floor() as usize).min(stops.len() - 1);
    stops[index]
}

fn drag_canvas(
    label: &'static str,
    stops: Vec<u8>,
    on_change: impl Fn(u8, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_change = std::rc::Rc::new(on_change);
    let stops = std::rc::Rc::new(stops);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let on_move = on_change.clone();
            let move_stops = stops.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.pressed_button != Some(MouseButton::Left)
                {
                    return;
                }
                let Some(drag) = cx
                    .try_global::<ActiveSlider>()
                    .and_then(|active| active.0)
                    .filter(|drag| drag.label == label)
                else {
                    return;
                };
                let next = stop_at_x(bounds, event.position.x, &move_stops);
                if next != drag.last_value {
                    cx.set_global(ActiveSlider(Some(SliderDrag {
                        label,
                        last_value: next,
                    })));
                    on_move(next, window, cx);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                let is_active = cx
                    .try_global::<ActiveSlider>()
                    .and_then(|active| active.0)
                    .is_some_and(|drag| drag.label == label);
                if is_active {
                    cx.set_global(ActiveSlider(None));
                }
            });
        },
    )
    .absolute()
    .size_full()
}

pub(crate) fn stepped_slider(
    label: &'static str,
    value: u8,
    range: SliderRange,
    on_change: impl Fn(u8, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let stops = range.stops();
    let active_index = nearest_stop_index(&stops, value);
    let fill_ratio = (active_index as f32 + 0.5) / stops.len().max(1) as f32;
    let stop_cells: Vec<_> = stops
        .iter()
        .map(|&stop| {
            let on_press = on_change.clone();
            div()
                .id((label, usize::from(stop)))
                .debug_selector(move || format!("{label}-{stop}"))
                .flex_1()
                .h_full()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.set_global(ActiveSlider(Some(SliderDrag {
                        label,
                        last_value: stop,
                    })));
                    on_press(stop, window, cx);
                })
        })
        .collect();
    let track = div()
        .relative()
        .h(px(20.))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(8.))
                .h(px(4.))
                .rounded_full()
                .bg(theme::ink(0.12)),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top(px(8.))
                .h(px(4.))
                .w(relative(fill_ratio))
                .rounded_full()
                .bg(theme::accent()),
        )
        .child(
            div()
                .absolute()
                .top(px(3.))
                .left(relative(fill_ratio))
                .ml(px(-7.))
                .size(px(14.))
                .rounded_full()
                .bg(theme::text()),
        )
        .child(drag_canvas(label, stops, on_change))
        .child(div().absolute().size_full().flex().children(stop_cells));
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(12.))
                .child(div().text_color(theme::text_muted()).child(label))
                .child(
                    div()
                        .text_color(theme::text_soft())
                        .child(format!("{value}%")),
                ),
        )
        .child(track)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{Context, Render, TestAppContext};

    use super::*;

    struct SliderHarness(Rc<Cell<u8>>);

    impl Render for SliderHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let value = self.0.clone();
            div().w(px(680.)).child(stepped_slider(
                "Brightness",
                self.0.get(),
                SliderRange {
                    min: 50,
                    max: 150,
                    step: 10,
                },
                move |next, _, _| value.set(next),
            ))
        }
    }

    #[gpui::test]
    fn slider_selects_clicked_stop_and_tracks_drag(cx: &mut TestAppContext) {
        let value = Rc::new(Cell::new(100));
        let (_, cx) = cx.add_window_view(|_, _| SliderHarness(value.clone()));
        let center = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is drawn"))
                .center()
        };
        let min_stop = center(cx, "Brightness-50");
        cx.simulate_mouse_down(min_stop, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 50);
        let max_stop = center(cx, "Brightness-150");
        cx.simulate_mouse_move(max_stop, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 150);
        cx.simulate_mouse_move(min_stop, None, gpui::Modifiers::none());
        assert_eq!(value.get(), 150);
    }

    #[gpui::test]
    fn stray_drag_across_track_does_not_change_value(cx: &mut TestAppContext) {
        let value = Rc::new(Cell::new(100));
        let (_, cx) = cx.add_window_view(|_, _| SliderHarness(value.clone()));
        let min_stop = cx
            .debug_bounds("Brightness-50")
            .expect("Brightness-50 is drawn")
            .center();
        let outside = gpui::point(min_stop.x, min_stop.y + px(80.));
        cx.simulate_mouse_down(outside, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(min_stop, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 100);
    }

    #[gpui::test]
    fn drag_continues_off_track_vertically_and_stops_on_mouse_up(cx: &mut TestAppContext) {
        let value = Rc::new(Cell::new(100));
        let (_, cx) = cx.add_window_view(|_, _| SliderHarness(value.clone()));
        let min_stop = cx
            .debug_bounds("Brightness-50")
            .expect("Brightness-50 is drawn")
            .center();
        let max_stop = cx
            .debug_bounds("Brightness-150")
            .expect("Brightness-150 is drawn")
            .center();
        cx.simulate_mouse_down(min_stop, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 50);
        let below_max = gpui::point(max_stop.x, max_stop.y + px(80.));
        cx.simulate_mouse_move(below_max, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 150);
        cx.simulate_mouse_up(below_max, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(min_stop, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(value.get(), 150);
    }

    #[test]
    fn nearest_stop_picks_closest_grid_value() {
        let stops = SliderRange {
            min: 0,
            max: 80,
            step: 8,
        }
        .stops();
        assert_eq!(stops[nearest_stop_index(&stops, 35)], 32);
        assert_eq!(stops[nearest_stop_index(&stops, 45)], 48);
    }
}
