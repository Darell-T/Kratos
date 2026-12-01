//! The composers, both frosted glass: the one that starts a new thread (the message and one row of controls, with a
//! tray tucked under it that holds where the thread will run), and the capsule that replies inside a thread.

use std::rc::Rc;

use gpui::{
    App, BoxShadow, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, Window, div, point, px, rgba,
};
use gpui_base::{
    Textarea,
    input::{InputEditorStyle, TextareaState},
};

use crate::{assets::Icon, context_ring::context_ring, frost::frosted, theme};

/// Message lines at rest and at most, in the new-thread composer and in the reply capsule.
pub(crate) const ROWS: (usize, usize) = (2, 8);
pub(crate) const REPLY_ROWS: (usize, usize) = (1, 6);
const CAPSULE: f32 = 60.;
const SETTING: f32 = 26.;
/// How much of the model's context the thread has used, until the engine reports it.
const SAMPLE_CONTEXT_USED: f32 = 0.34;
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

/// What sending does: the shell's handler, shared by the send button and the Enter key.
pub(crate) type SendAction = Rc<dyn Fn(&mut Window, &mut App)>;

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

pub(crate) fn composer(
    message: &Entity<TextareaState>,
    state: State,
    send: SendAction,
) -> impl IntoElement {
    // Reversed so the tray is drawn first and its top can slide under the surface.
    div()
        .flex()
        .flex_col_reverse()
        .child(div().px(px(TRAY_INSET)).mt(px(-TRAY_RADIUS)).child(tray()))
        .child(surface(message, state, send))
}

fn surface(message: &Entity<TextareaState>, state: State, send: SendAction) -> impl IntoElement {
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
            .shadow(vec![shadow()])
            .child(
                div()
                    .min_h(px(ROWS.0 as f32 * LINE_HEIGHT))
                    .text_size(px(MESSAGE_SIZE))
                    .line_height(px(LINE_HEIGHT))
                    .child(Textarea::new(message)),
            )
            .child(toolbar(state, send)),
    )
}

/// Add and access on the left; the model, the mic and send on the right.
fn toolbar(state: State, send: SendAction) -> impl IntoElement {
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
                .child("Opus 5.5")
                .child(div().text_color(theme::text_muted()).child("High")),
        )
        .child(icon_button(Icon::MIC))
        .child(send_button(CONTROL, state.has_text, send))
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
fn send_button(size: f32, has_text: bool, send: SendAction) -> impl IntoElement {
    let (fill, arrow) = if has_text {
        (theme::amber(), rgba(0x1A1206FF))
    } else {
        (rgba(0xFFFFFF14), theme::text_faint())
    };
    div()
        .id("send")
        .size(px(size))
        .ml(px(4.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .on_click(move |_, window, cx| send(window, cx))
        .child(Icon::ARROW_UP.render(16., arrow))
}

fn shadow() -> BoxShadow {
    BoxShadow {
        color: Hsla::black().opacity(0.35),
        offset: point(px(0.), px(16.)),
        blur_radius: px(40.),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The reply inside a thread: a one-line capsule of the same glass, with attach at its start, and a quiet line of
/// settings under its right end: the model picker, the thread's access, and how much context is used.
pub(crate) fn reply_composer(
    reply: &Entity<TextareaState>,
    state: State,
    send: SendAction,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .child(capsule(reply, state, send))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .pr(px(14.))
                .text_size(px(12.))
                .text_color(theme::text_soft())
                .child(
                    setting()
                        .gap(px(6.))
                        .child(Icon::CLAUDE.render(12., theme::claude_brand()))
                        .child("Opus 5.5")
                        .child(div().text_color(theme::text_muted()).child("High")),
                )
                .child(setting().text_color(warning()).child("Full access"))
                .child(
                    div()
                        .ml(px(4.))
                        .flex()
                        .child(context_ring(SAMPLE_CONTEXT_USED)),
                ),
        )
}

fn capsule(reply: &Entity<TextareaState>, state: State, send: SendAction) -> impl IntoElement {
    frosted(
        CAPSULE / 2.,
        BLUR,
        div()
            .w_full()
            .min_h(px(CAPSULE))
            .flex()
            .items_center()
            .gap(px(12.))
            .p(px(10.))
            .rounded(px(CAPSULE / 2.))
            .border_1()
            .border_color(rim(state.focused))
            .bg(theme::glass())
            .shadow(vec![shadow()])
            .child(
                div()
                    .size(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(theme::on_glass())
                    .hover(|style| style.bg(theme::hover()))
                    .child(Icon::PLUS.render(18., theme::text_soft())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(MESSAGE_SIZE))
                    .line_height(px(22.))
                    .child(Textarea::new(reply)),
            )
            .child(icon_button(Icon::MIC))
            .child(send_button(40., state.has_text, send)),
    )
}

/// A setting under the reply capsule: plain text until the pointer is over it.
fn setting() -> Div {
    div()
        .h(px(SETTING))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::hover()))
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
