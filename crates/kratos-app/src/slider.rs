use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, ParentElement,
    Styled, Window, div, px, relative,
};

use crate::theme;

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
}

pub(crate) fn stepped_slider(
    label: &'static str,
    value: u8,
    range: SliderRange,
    on_change: impl Fn(u8, &mut Window, &mut App) + Clone + 'static,
) -> AnyElement {
    let stops = range.stops();
    let active_index = stops
        .iter()
        .position(|&stop| stop >= value)
        .unwrap_or_else(|| stops.len().saturating_sub(1));
    let fill_ratio = (active_index as f32 + 0.5) / stops.len().max(1) as f32;
    let stop_cells = stops.iter().map(|&stop| {
        let on_press = on_change.clone();
        let on_drag = on_change.clone();
        div()
            .id((label, usize::from(stop)))
            .debug_selector(move || format!("{label}-{stop}"))
            .flex_1()
            .h_full()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_press(stop, window, cx);
            })
            .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                if event.pressed_button == Some(MouseButton::Left) && stop != value {
                    on_drag(stop, window, cx);
                }
            })
    });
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
}
