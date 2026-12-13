use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Anchored, AnchoredPositionMode, Animation, AnimationExt as _, AnyElement, App, Div,
    ElementId, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels,
    Point, Rgba, SharedString, Stateful, Styled, Window, anchored, deferred, div, ease_out_quint,
    fade_out_when_removed, px,
};

use std::time::Duration;

use crate::{assets::Icon, motion, theme};

const ROW: f32 = 30.;

const OPEN: Duration = Duration::from_millis(180);
const CLOSE: Duration = Duration::from_millis(120);
const ROW_IN: f32 = 0.16;
const ROW_STAGGER: f32 = 0.025;
const RISE: f32 = 6.;

fn surface() -> Rgba {
    theme::surface(1.)
}

pub(crate) fn popover(
    id: impl Into<ElementId>,
    anchor: Anchor,
    offset: Point<Pixels>,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    let from = match anchor {
        Anchor::BottomLeft | Anchor::BottomRight | Anchor::BottomCenter => RISE,
        _ => -RISE,
    };
    placed(
        anchored()
            .position_mode(AnchoredPositionMode::Local)
            .anchor(anchor)
            .position(offset),
        id,
        from,
        width,
        dismiss,
        items,
    )
}

pub(crate) fn at_pointer(
    id: impl Into<ElementId>,
    at: Point<Pixels>,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    placed(
        anchored()
            .position_mode(AnchoredPositionMode::Window)
            .position(at),
        id,
        -RISE,
        width,
        dismiss,
        items,
    )
}

fn placed(
    anchored: Anchored,
    id: impl Into<ElementId>,
    from: f32,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = AnyElement>,
) -> impl IntoElement {
    let id = id.into();
    deferred(fade_out_when_removed(
        id.clone(),
        CLOSE,
        anchored.snap_to_window_with_margin(px(8.)).child(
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
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(dismiss)
                .children(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(index, row)| cascade(index, row, from)),
                )
                .with_animation("appear", motion::appear(OPEN), move |menu, shown| {
                    menu.opacity(shown).relative().top(px(from * (1. - shown)))
                }),
        ),
    ))
    .with_priority(1)
}

fn cascade(index: usize, row: AnyElement, from: f32) -> AnyElement {
    let delay = ROW_STAGGER * index as f32;
    let total = delay + ROW_IN;
    let ease = ease_out_quint();
    div()
        .child(row)
        .with_animation(
            ("menu-row-in", index),
            Animation::new(Duration::from_secs_f32(total)),
            move |row, done| {
                let shown = ease(((done * total - delay) / ROW_IN).clamp(0., 1.));
                row.opacity(shown)
                    .relative()
                    .top(px(from * 0.7 * (1. - shown)))
            },
        )
        .into_any_element()
}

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

pub(crate) fn separator() -> Div {
    div().h(px(1.)).my(px(4.)).mx(px(4.)).bg(theme::divider())
}

pub(crate) fn shortcut(keys: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(11.))
        .text_color(theme::text_faint())
        .child(keys.into())
}

pub(crate) fn corner_popover(
    id: impl Into<ElementId>,
    anchor: Anchor,
    offset: Point<Pixels>,
    width: f32,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    items: impl IntoIterator<Item = AnyElement>,
) -> Div {
    let corner = div().absolute().top_0();
    let corner = match anchor {
        Anchor::TopLeft
        | Anchor::BottomLeft
        | Anchor::LeftCenter
        | Anchor::TopCenter
        | Anchor::BottomCenter => corner.left_0(),
        Anchor::TopRight | Anchor::BottomRight | Anchor::RightCenter => corner.right_0(),
    };
    corner.child(popover(id, anchor, offset, width, dismiss, items))
}
