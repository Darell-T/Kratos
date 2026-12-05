//! The model picker in the composers: the provider's mark, its model and the effort, and a menu of the providers to
//! switch the thread to. The shell owns which provider a thread uses; the picker shows it and reports a pick.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, App, Context, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point, px, rgba,
};

use crate::{provider::Provider, theme};

/// What picking a provider does.
pub(crate) type Pick = Rc<dyn Fn(Provider, &mut Window, &mut App)>;

pub(crate) struct ModelPicker {
    /// The provider the thread on screen uses, as the shell last said.
    pub(crate) current: Provider,
    open: bool,
    pick: Pick,
}

impl ModelPicker {
    pub(crate) fn new(pick: Pick) -> Self {
        Self {
            current: Provider::default(),
            open: false,
            pick,
        }
    }
}

impl Render for ModelPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current;
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("model-picker")
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(self.open, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(|picker, _, _, cx| {
                        picker.open = !picker.open;
                        cx.notify();
                    }))
                    .child(current.mark().render(13., current.tint()))
                    .child(current.model())
                    .child(div().text_color(theme::text_muted()).child("High")),
            )
            .when(self.open, |picker| {
                // The menu opens upward from the button's right end, since the composers sit low in the window.
                picker.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl ModelPicker {
    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = Provider::ALL.into_iter().map(|provider| {
            let chosen = provider == self.current;
            div()
                .id(provider.name())
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(9.))
                .rounded(px(7.))
                .cursor_pointer()
                .when(chosen, |item| item.bg(theme::hover()))
                .hover(|style| style.bg(theme::hover()))
                .on_click(cx.listener(move |picker, _, window, cx| {
                    picker.open = false;
                    (picker.pick)(provider, window, cx);
                    cx.notify();
                }))
                .child(provider.mark().render(14., provider.tint()))
                .child(div().text_color(theme::text()).child(provider.name()))
                .child(div().flex_1())
                .child(
                    div()
                        .text_color(theme::text_muted())
                        .child(provider.model()),
                )
        });
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .anchor(Anchor::BottomRight)
                .position(point(px(0.), px(-6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("model-menu")
                        .occlude()
                        .w(px(230.))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(theme::glass_rim())
                        .bg(rgba(0x161614FF))
                        .text_size(px(12.5))
                        .on_mouse_down_out(cx.listener(|picker, _, _, cx| {
                            picker.open = false;
                            cx.notify();
                        }))
                        .children(items),
                ),
        )
    }
}
