use std::{path::Path, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Div, ElementId, InteractiveElement, ParentElement, SharedString, Stateful,
    Styled, Window, div, px,
};
use gpui_base::input::TextareaState;

use crate::{access, composer, theme};

pub(crate) type WindowAction = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) fn textarea(
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) -> TextareaState {
    let mut state = TextareaState::new(window, cx)
        .auto_grow(rows.0, rows.1)
        .placeholder(placeholder);
    state.set_editor_style(composer::editor_style());
    state
}

pub(crate) fn icon_button(id: impl Into<ElementId>, size: f32, radius: f32) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
}

pub(crate) fn toggle_switch(enabled: bool) -> Div {
    div()
        .w(px(26.))
        .h(px(15.))
        .p(px(2.))
        .flex()
        .rounded_full()
        .when(enabled, |track| {
            track.justify_end().bg(access::plan_color())
        })
        .when(!enabled, |track| track.bg(theme::ink(0.12)))
        .child(div().size(px(11.)).rounded_full().bg(if enabled {
            theme::surface(1.)
        } else {
            theme::text_muted()
        }))
}

pub(crate) fn file_name(path: &Path) -> SharedString {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
        .into()
}
