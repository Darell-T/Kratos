use std::{path::Path, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Div, ElementId, Entity, InteractiveElement, ParentElement, SharedString,
    Stateful, Styled, Window, div, px,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{access, assets::Icon, composer, theme};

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

pub(crate) fn card() -> Div {
    div()
        .rounded(px(12.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::card())
}

pub(crate) fn pill_button(
    id: impl Into<ElementId>,
    icon: Option<Icon>,
    label: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(theme::on_glass())
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .when_some(icon, |button, icon| {
            button.child(icon.render(13., theme::text_muted()))
        })
        .child(label)
}

pub(crate) fn key_chip(keys: &'static str) -> Div {
    if keys.is_empty() {
        return div();
    }
    div()
        .px(px(5.))
        .h(px(18.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.03))
        .font_family(theme::MONO_FONT)
        .text_size(px(10.))
        .text_color(theme::text_muted())
        .child(keys)
}

pub(crate) fn search_box(input: &Entity<TextareaState>) -> Div {
    div()
        .h(px(30.))
        .px(px(9.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(8.))
        .bg(theme::on_glass())
        .text_size(px(12.5))
        .child(Icon::SEARCH.render(13., theme::text_muted()))
        .child(div().flex_1().min_w_0().child(Textarea::new(input)))
}

pub(crate) fn toggle_item<T: PartialEq>(items: &mut Vec<T>, item: T) {
    match items.iter().position(|existing| *existing == item) {
        Some(index) => {
            items.remove(index);
        }
        None => items.push(item),
    }
}
