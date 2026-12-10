//! What a pane says when it has nothing to show or something went wrong: a short title, a sentence on what to do, and
//! sometimes a button that does it, in the middle of the space the content would fill.

use gpui::{
    Div, ElementId, FontWeight, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::{theme, ui::WindowAction};

pub(crate) fn notice(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .w_full()
        .min_h(px(160.))
        .p(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_soft())
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(300.))
                .text_size(px(12.5))
                .line_height(px(18.))
                .text_center()
                .text_color(theme::text_muted())
                .child(detail.into()),
        )
}

/// The button under a notice that fixes what it says.
pub(crate) fn notice_button(
    id: impl Into<ElementId>,
    label: &'static str,
    action: WindowAction,
) -> Stateful<Div> {
    div()
        .id(id)
        .mt(px(8.))
        .h(px(28.))
        .px(px(12.))
        .flex()
        .items_center()
        .rounded(px(7.))
        .border_1()
        .border_color(theme::divider())
        .text_size(px(12.5))
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|button| button.bg(theme::hover()))
        .on_click(move |_, window, cx| action(window, cx))
        .child(label)
}
