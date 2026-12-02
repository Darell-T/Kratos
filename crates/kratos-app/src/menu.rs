//! The window's popup menus: one look for every menu, from the model picker to a thread's actions. A menu hangs from
//! the control that opened it and closes when a click lands outside it.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, AnimationExt as _, App, Div, ElementId, InteractiveElement,
    IntoElement, MouseDownEvent, ParentElement, Pixels, Point, Rgba, SharedString, Stateful,
    Styled, Window, anchored, deferred, div, px, rgba,
};

use crate::{assets::Icon, motion, theme};

const ROW: f32 = 30.;

fn surface() -> Rgba {
    rgba(0x161614FF)
}

/// A menu `width` wide, whose `anchor` corner sits `offset` from its parent's top left. Its parent should be
/// `relative`. It fades in as it settles into place, and a click anywhere outside it calls `dismiss`.
pub(crate) fn popover(
    id: impl Into<ElementId>,
    anchor: Anchor,
    offset: Point<Pixels>,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = gpui::AnyElement>,
) -> impl IntoElement {
    deferred(
        anchored()
            .position_mode(AnchoredPositionMode::Local)
            .anchor(anchor)
            .position(offset)
            .snap_to_window_with_margin(px(8.))
            .child(
                div()
                    .id(id)
                    .occlude()
                    .w(px(width))
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::glass_rim())
                    .bg(surface())
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::Hsla::black().opacity(0.45),
                        offset: gpui::point(px(0.), px(10.)),
                        blur_radius: px(28.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .text_size(px(12.5))
                    .text_color(theme::text_soft())
                    .on_mouse_down_out(dismiss)
                    .children(items)
                    .with_animation("appear", motion::appear(motion::QUICK), |menu, shown| {
                        menu.opacity(shown).mt(px(-4. * (1. - shown)))
                    }),
            ),
    )
    .with_priority(1)
}

/// A menu row: the pointer lights it, and a click runs it.
pub(crate) fn item(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .min_h(px(ROW))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(9.))
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
}

/// A row with an icon, a name, and a check after it when it is the current choice.
pub(crate) fn choice(
    id: impl Into<ElementId>,
    icon: Option<(Icon, Rgba)>,
    name: impl Into<SharedString>,
    chosen: bool,
) -> Stateful<Div> {
    item(id)
        .when(chosen, |row| row.text_color(theme::text()))
        .children(icon.map(|(icon, color)| icon.render(14., color)))
        .child(div().flex_1().min_w_0().truncate().child(name.into()))
        .when(chosen, |row| {
            row.child(Icon::CHECK.render(13., theme::text_soft()))
        })
}

/// A row with a name and, under it, a line saying what picking it means.
pub(crate) fn described(
    id: impl Into<ElementId>,
    icon: (Icon, Rgba),
    name: &'static str,
    detail: &'static str,
    chosen: bool,
) -> Stateful<Div> {
    item(id)
        .py(px(6.))
        .items_start()
        .when(chosen, |row| row.bg(theme::hover()))
        .child(div().pt(px(2.)).child(icon.0.render(14., icon.1)))
        .child(
            div()
                .flex_1()
                // Lets the detail wrap inside the menu instead of pushing the row wider.
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(div().text_color(theme::text()).child(name))
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .text_color(theme::text_muted())
                        .child(detail),
                ),
        )
        .when(chosen, |row| {
            row.child(
                div()
                    .pt(px(2.))
                    .child(Icon::CHECK.render(13., theme::text_soft())),
            )
        })
}

/// A quiet heading over a group of rows.
pub(crate) fn heading(text: &'static str) -> Div {
    div()
        .h(px(26.))
        .px(px(9.))
        .flex()
        .items_center()
        .text_size(px(11.))
        .text_color(theme::text_faint())
        .child(text)
}

/// A hairline between groups of rows.
pub(crate) fn separator() -> Div {
    div().h(px(1.)).my(px(4.)).mx(px(4.)).bg(theme::divider())
}

/// A shortcut shown at the end of a row.
pub(crate) fn shortcut(keys: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(11.))
        .text_color(theme::text_faint())
        .child(keys.into())
}
