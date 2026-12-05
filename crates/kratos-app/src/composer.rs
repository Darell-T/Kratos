//! The composers, both frosted glass: the one that starts a new thread (where the thread will run, in a row above one
//! card that holds the message and its controls), and the capsule that replies inside a thread.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, BoxShadow, Div, Entity, ExternalPaths, Hsla, InteractiveElement, IntoElement,
    ParentElement, Rgba, SharedString, StatefulInteractiveElement, Styled, Window, div, point, px,
    rgba,
};
use gpui_base::{
    Textarea,
    input::{InputEditorStyle, Paste, TextareaState},
};

use crate::{
    access::AccessPicker, assets::Icon, attached, dictation, environment::Environment,
    frost::frosted, picker::ModelPicker, ring::context_ring, theme,
};

/// Message lines at rest and at most, in the new-thread composer and in the reply capsule.
pub(crate) const ROWS: (usize, usize) = (2, 8);
pub(crate) const REPLY_ROWS: (usize, usize) = (1, 6);
const CAPSULE: f32 = 60.;
/// How much of the model's context the thread has used, until the engine reports it.
pub(crate) const SAMPLE_CONTEXT_USED: f32 = 0.34;
const RADIUS: f32 = 19.;
const PADDING: f32 = 14.;
const MESSAGE_SIZE: f32 = 14.;
const LINE_HEIGHT: f32 = 20.;
/// How far the wallpaper's dimming around the new-thread composer reaches before it fades out.
const HALO_REACH: f32 = 120.;
const CONTROL: f32 = 32.;
const GAP: f32 = 10.;

pub(crate) fn rim(focused: bool) -> Rgba {
    rgba(if focused { 0xFFFFFF33 } else { 0xFFFFFF1A })
}

/// What a button in the composer does: the shell's handler.
pub(crate) type SendAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Attaching files dropped on the composer.
pub(crate) type DropFiles = Rc<dyn Fn(&ExternalPaths, &mut Window, &mut App)>;

/// Attaching what the clipboard holds when it is files or a picture. Says whether it did, so text pastes otherwise.
pub(crate) type PasteFiles = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

/// What the composer shows that depends on the message, focus and the agent.
#[derive(Clone, Copy, Debug)]
pub(crate) struct State {
    pub(crate) has_text: bool,
    pub(crate) focused: bool,
    /// Whether the agent is busy, so send becomes stop while the message is empty.
    pub(crate) working: bool,
}

/// The composer's controls and what they do.
pub(crate) struct Controls {
    pub(crate) state: State,
    pub(crate) send: SendAction,
    pub(crate) stop: SendAction,
    pub(crate) attach: SendAction,
    pub(crate) picker: Entity<ModelPicker>,
    pub(crate) access: Entity<AccessPicker>,
    /// The files to send with the message, as chips.
    pub(crate) attachments: Vec<AnyElement>,
    pub(crate) drop: DropFiles,
    pub(crate) paste: PasteFiles,
}

/// The message's text, placeholder, caret and selection colors. gpui-base leaves every one transparent until the app
/// sets them.
pub(crate) fn editor_style() -> InputEditorStyle {
    InputEditorStyle {
        foreground: theme::text().into(),
        muted_foreground: theme::text_muted().into(),
        caret: theme::text().into(),
        selection: theme::ink(0.2).into(),
        ..InputEditorStyle::default()
    }
}

pub(crate) fn composer(
    message: &Entity<TextareaState>,
    controls: Controls,
    environment: Entity<Environment>,
    dim: f32,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .shadow(vec![halo(dim)])
        .child(environment)
        .child(frosted(
            RADIUS,
            div()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rim(controls.state.focused))
                .bg(theme::composer_glass())
                .shadow(vec![shadow()])
                .child(surface(message, controls)),
        ))
}

/// A soft shadow in the window's own color around the new-thread composer and the row above it, which dims the
/// wallpaper there by `dim` and fades out with distance, so the row reads over any picture.
fn halo(dim: f32) -> BoxShadow {
    BoxShadow {
        color: theme::with_alpha(theme::current().background, dim).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(HALO_REACH),
        spread_radius: px(HALO_REACH / 4.),
        inset: false,
    }
}

fn surface(message: &Entity<TextareaState>, controls: Controls) -> impl IntoElement {
    let state = controls.state;
    takes_files(div(), controls.drop, controls.paste)
        .flex()
        .flex_col()
        .gap(px(GAP))
        .p(px(PADDING))
        .when(!controls.attachments.is_empty(), |surface| {
            surface.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(controls.attachments),
            )
        })
        .child(
            div()
                .min_h(px(ROWS.0 as f32 * LINE_HEIGHT))
                .text_size(px(MESSAGE_SIZE))
                .line_height(px(LINE_HEIGHT))
                .child(Textarea::new(message)),
        )
        .child(
            div()
                .h(px(CONTROL))
                .flex()
                .items_center()
                .gap(px(2.))
                .text_size(px(13.))
                .child(attach_button("attach", CONTROL, controls.attach))
                .child(controls.access)
                .child(div().flex_1())
                .child(controls.picker)
                .children(mic_button("dictate", CONTROL, message.clone()))
                .child(send_button(CONTROL, state, controls.send, controls.stop)),
        )
}

fn attach_button(id: &'static str, size: f32, attach: SendAction) -> impl IntoElement {
    div()
        .id(id)
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
        .on_click(move |_, window, cx| attach(window, cx))
        .child(Icon::PLUS.render(size / 2., theme::text_soft()))
}

/// The side of the stop button's square, and how round its corners are.
const STOP_SQUARE: f32 = 12.;
const STOP_CORNER: f32 = 3.;

/// Starts the operating system's voice typing in `message`, so what the user says is typed there. Absent where Kratos
/// cannot start voice typing.
fn mic_button(
    id: &'static str,
    size: f32,
    message: Entity<TextareaState>,
) -> Option<impl IntoElement> {
    dictation::AVAILABLE.then(|| {
        div()
            .id(id)
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(move |_, window, cx| {
                message.update(cx, |state, cx| state.focus(window, cx));
                dictation::start();
            })
            .child(Icon::MIC.render(size / 2., theme::text_soft()))
    })
}

/// Send is dimmed until there is a message to send. While the agent works and the message is empty, it stops the
/// agent instead.
pub(crate) fn send_button(
    size: f32,
    state: State,
    send: SendAction,
    stop: SendAction,
) -> impl IntoElement {
    let stopping = state.working && !state.has_text;
    let button = div()
        .id("send")
        .size(px(size))
        .ml(px(4.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full();
    if stopping {
        // A plain square with nothing behind it, until the pointer comes over it.
        return button
            .cursor_pointer()
            .hover(|button| button.bg(theme::ink(0.08)))
            .on_click(move |_, window, cx| stop(window, cx))
            .child(
                div()
                    .size(px(STOP_SQUARE))
                    .rounded(px(STOP_CORNER))
                    .bg(theme::text()),
            );
    }
    let (fill, mark): (Rgba, Rgba) = if state.has_text {
        (theme::text(), theme::window())
    } else {
        (theme::ink(0.08), theme::text_faint())
    };
    button
        .bg(fill)
        .when(state.has_text, |button| button.cursor_pointer())
        .on_click(move |_, window, cx| send(window, cx))
        .child(Icon::ARROW_UP.render(16., mark))
}

pub(crate) fn shadow() -> BoxShadow {
    BoxShadow {
        color: Hsla::black().opacity(0.35),
        offset: point(px(0.), px(16.)),
        blur_radius: px(40.),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The reply inside a thread: a one-line capsule of the same glass, with attach at its start, and a quiet line of
/// settings under its right end: the model picker, the thread's access, and how much context is used. `above` holds
/// what waits to be sent: queued messages, or the message being edited.
pub(crate) fn reply_composer(
    reply: &Entity<TextareaState>,
    controls: Controls,
    above: Option<AnyElement>,
) -> impl IntoElement {
    let Controls {
        state,
        send,
        stop,
        attach,
        picker,
        access,
        attachments,
        drop,
        paste,
    } = controls;
    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .children(above.map(|above| div().w_full().px(px(14.)).child(above)))
        .when(!attachments.is_empty(), |reply| {
            reply.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(attachments),
            )
        })
        .child(frosted(
            CAPSULE / 2.,
            takes_files(div(), drop, paste)
                .w_full()
                .min_h(px(CAPSULE))
                .flex()
                .items_center()
                .gap(px(12.))
                .p(px(10.))
                .rounded(px(CAPSULE / 2.))
                .border_1()
                .border_color(rim(state.focused))
                .bg(theme::composer_glass())
                .shadow(vec![shadow()])
                .child(
                    div()
                        .rounded_full()
                        .bg(theme::on_glass())
                        .child(attach_button("attach-reply", 40., attach)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(MESSAGE_SIZE))
                        .line_height(px(22.))
                        .child(Textarea::new(reply)),
                )
                .children(mic_button("dictate-reply", 40., reply.clone()))
                .child(send_button(40., state, send, stop)),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .pr(px(14.))
                .text_size(px(12.))
                .text_color(theme::text_soft())
                .child(picker)
                .child(access)
                .child(
                    div()
                        .ml(px(4.))
                        .flex()
                        .child(context_ring(SAMPLE_CONTEXT_USED)),
                ),
        )
}

/// Lets `surface` take files: dropped on it, or pasted while its message has the keyboard. Its rim lights up while
/// files are dragged over it. A paste is caught before the message box sees it, and let through when it is text.
fn takes_files(surface: Div, drop: DropFiles, paste: PasteFiles) -> Div {
    surface
        .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(theme::accent()))
        .on_drop(move |paths: &ExternalPaths, window, cx| drop(paths, window, cx))
        .capture_action(move |_: &Paste, window, cx| {
            if paste(window, cx) {
                cx.stop_propagation();
            }
        })
}

/// A file to send with the message: its icon and name, and a button that takes it off.
pub(crate) fn attachment(name: SharedString, index: usize, remove: SendAction) -> AnyElement {
    div()
        .h(px(28.))
        .pl(px(8.))
        .pr(px(3.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::on_glass())
        .text_size(px(12.))
        .text_color(theme::text_soft())
        .child(attached::icon(&name).render(13.))
        .child(div().max_w(px(180.)).truncate().child(name))
        .child(
            div()
                .id(("remove-attachment", index))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| remove(window, cx))
                .child(Icon::X.render(10., theme::text_muted())),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui::{
        AppContext as _, ClipboardItem, Context, Focusable as _, Image, ImageFormat, Render,
        TestAppContext,
    };

    use super::*;

    /// A message box that takes files the way the composer does.
    struct Taker {
        message: Entity<TextareaState>,
        pasted: Rc<Cell<usize>>,
    }

    impl Render for Taker {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pasted = self.pasted.clone();
            takes_files(
                div().size_full(),
                Rc::new(|_, _, _| {}),
                Rc::new(move |_, cx| {
                    let picture = cx
                        .read_from_clipboard()
                        .and_then(|item| attached::Pasted::from(&item));
                    pasted.set(pasted.get() + usize::from(picture.is_some()));
                    picture.is_some()
                }),
            )
            .child(Textarea::new(&self.message))
        }
    }

    #[gpui::test]
    fn a_pasted_picture_is_taken_before_the_box_and_text_still_pastes(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let pasted = Rc::new(Cell::new(0));
        let (taker, cx) = cx.add_window_view(|window, cx| Taker {
            message: cx.new(|cx| TextareaState::new(window, cx)),
            pasted: pasted.clone(),
        });
        let message = taker.read_with(cx, |taker, _| taker.message.clone());
        cx.update(|window, cx| message.focus_handle(cx).focus(window, cx));

        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Png,
            vec![1, 2, 3],
        )));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(pasted.get(), 1, "the picture was taken");
        assert_eq!(message.read_with(cx, |message, _| message.value()), "");

        cx.write_to_clipboard(ClipboardItem::new_string("hello".into()));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(pasted.get(), 1);
        assert_eq!(
            message.read_with(cx, |message, _| message.value()),
            "hello",
            "text reaches the box"
        );
    }
}
