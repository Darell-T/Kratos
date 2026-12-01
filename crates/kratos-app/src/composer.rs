//! The composer that starts a new thread: frosted glass holding the message and one row of controls, with a tray
//! tucked under it that holds where the thread will run.

use gpui::{
    BoxShadow, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Rgba, Styled,
    div, point, px, rgba,
};
use gpui_base::{
    Textarea,
    input::{InputEditorStyle, TextareaState},
};

use crate::{assets::Icon, frost::frosted, theme};

/// Message lines at rest and at most.
pub(crate) const ROWS: (usize, usize) = (2, 8);
const RADIUS: f32 = 18.;
const PADDING: f32 = 16.;
const MESSAGE_SIZE: f32 = 15.;
const LINE_HEIGHT: f32 = 22.5;
const CONTROL: f32 = 32.;
const GAP: f32 = 10.;
/// How strongly the glass blurs the wallpaper behind it.
const BLUR: f32 = 28.;
const TRAY_HEIGHT: f32 = 40.;
const TRAY_RADIUS: f32 = RADIUS - 4.;
/// How far the tray is inset from each side of the surface, so it reads as tucked under it.
const TRAY_INSET: f32 = 14.;

fn rim(focused: bool) -> Rgba {
    rgba(if focused { 0xFFFFFF33 } else { 0xFFFFFF1A })
}

fn tray_glass() -> Rgba {
    rgba(0x0E0E0DB8)
}

fn tray_text() -> Rgba {
    rgba(0xB5AFA1FF)
}

/// Full access is the setting with the most reach, so it is the one shown in a warning color.
fn warning() -> Rgba {
    rgba(0xF0A23CFF)
}

/// What the composer shows that depends on the message and focus.
#[derive(Clone, Copy, Debug)]
pub(crate) struct State {
    pub(crate) has_text: bool,
    pub(crate) focused: bool,
}

/// The message's text, placeholder, caret and selection colors. gpui-base leaves every one transparent until the app
/// sets them.
pub(crate) fn editor_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: theme::text().into(),
        muted_foreground: theme::text_muted().into(),
        caret: theme::amber().into(),
        selection: rgba(0xFFB00040).into(),
        ..InputEditorStyle::default()
    }
}

pub(crate) fn composer(message: &Entity<TextareaState>, state: State) -> impl IntoElement {
    // Reversed so the tray is drawn first and its top can slide under the surface.
    div()
        .flex()
        .flex_col_reverse()
        .child(div().px(px(TRAY_INSET)).mt(px(-TRAY_RADIUS)).child(tray()))
        .child(surface(message, state))
}

fn surface(message: &Entity<TextareaState>, state: State) -> impl IntoElement {
    frosted(
        RADIUS,
        BLUR,
        div()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .p(px(PADDING))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rim(state.focused))
            .bg(theme::glass())
            .shadow(vec![BoxShadow {
                color: Hsla::black().opacity(0.35),
                offset: point(px(0.), px(16.)),
                blur_radius: px(40.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                div()
                    .min_h(px(ROWS.0 as f32 * LINE_HEIGHT))
                    .text_size(px(MESSAGE_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .child(Textarea::new(message)),
            )
            .child(toolbar(state)),
    )
}

/// Add and access on the left; the model, the mic and send on the right.
fn toolbar(state: State) -> impl IntoElement {
    div()
        .h(px(CONTROL))
        .flex()
        .items_center()
        .gap(px(2.))
        .text_size(px(13.))
        .child(icon_button(Icon::PLUS))
        .child(
            control()
                .gap(px(6.))
                .text_color(warning())
                .child(Icon::LOCK.render(12., warning()))
                .child("Full access"),
        )
        .child(div().flex_1())
        .child(
            control()
                .gap(px(6.))
                .child(Icon::CLAUDE.render(14., theme::claude_brand()))
                .child("Claude Opus 5.5")
                .child(div().text_color(theme::text_muted()).child("High")),
        )
        .child(icon_button(Icon::MIC))
        .child(send(state.has_text))
}

/// A text control on the glass: transparent until the pointer is over it.
fn control() -> Div {
    div()
        .h(px(CONTROL))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(CONTROL / 2.))
        .hover(|style| style.bg(theme::hover()))
}

fn icon_button(icon: Icon) -> impl IntoElement {
    div()
        .size(px(CONTROL))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(16., theme::text_muted()))
}

/// Send is dimmed until there is a message to send.
fn send(has_text: bool) -> impl IntoElement {
    let (fill, arrow) = if has_text {
        (theme::amber(), rgba(0x1A1206FF))
    } else {
        (rgba(0xFFFFFF14), theme::text_faint())
    };
    div()
        .size(px(CONTROL))
        .ml(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .child(Icon::ARROW_UP.render(16., arrow))
}

/// Where the thread will run (the folder, the machine and the worktree), in a tray tucked under the surface. Its top
/// part, as tall as its corner rounding, sits behind the surface.
fn tray() -> impl IntoElement {
    let item = |icon: Icon, label: &'static str| {
        div()
            .h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(8.))
            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            .child(icon.render(13., tray_text()))
            .child(label)
    };
    frosted(
        TRAY_RADIUS,
        BLUR,
        div()
            .h(px(TRAY_HEIGHT + TRAY_RADIUS))
            .pt(px(TRAY_RADIUS))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(TRAY_RADIUS))
            .border_1()
            .border_color(rim(false))
            .bg(tray_glass())
            .text_size(px(12.))
            .text_color(tray_text())
            .child(item(Icon::FOLDER, "dev-tool"))
            .child(
                item(Icon::MONITOR, "this machine")
                    .child(div().size(px(6.)).rounded_full().bg(theme::green())),
            )
            .child(item(Icon::BRANCH, "new worktree")),
    )
}
