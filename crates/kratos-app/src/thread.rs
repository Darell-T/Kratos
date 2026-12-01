//! A thread: the messages sent so far, and the reply capsule at the bottom. Agents' replies arrive with the engine.

use gpui::{
    Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgba,
};
use gpui_base::input::TextareaState;

use crate::{
    composer::{SendAction, State, reply_composer},
    frost::frosted,
    theme,
};

const WIDTH: f32 = 720.;
const BUBBLE_WIDTH: f32 = 520.;
const BUBBLE_RADIUS: f32 = 16.;
/// The longest a thread's title gets before it is cut short.
const TITLE_LENGTH: usize = 40;

/// A thread's title, from its first message: the first line, cut short at a word if it runs long.
pub(crate) fn title_from(message: &str) -> SharedString {
    let line = message.lines().next().unwrap_or_default().trim();
    if line.chars().count() <= TITLE_LENGTH {
        return line.to_owned().into();
    }
    let cut: String = line.chars().take(TITLE_LENGTH).collect();
    let words = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", words.trim_end()).into()
}

pub(crate) fn thread(
    messages: &[SharedString],
    reply: &Entity<TextareaState>,
    state: State,
    send: SendAction,
) -> impl IntoElement {
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id("transcript")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(28.))
                .child(
                    div()
                        .w(px(WIDTH))
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .children(messages.iter().cloned().map(bubble)),
                ),
        )
        .child(
            div()
                .flex()
                .justify_center()
                .pt(px(12.))
                .pb(px(20.))
                .child(div().w(px(WIDTH)).child(reply_composer(reply, state, send))),
        )
}

/// One of your messages, in a glass bubble on the right.
fn bubble(text: SharedString) -> impl IntoElement {
    div().flex().justify_end().child(frosted(
        BUBBLE_RADIUS,
        24.,
        div()
            .max_w(px(BUBBLE_WIDTH))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(BUBBLE_RADIUS))
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .bg(theme::glass())
            .text_size(px(14.))
            .line_height(px(21.))
            .child(text),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_first_line_is_the_title() {
        assert_eq!(
            title_from("Fix the sidebar\nand the tray"),
            "Fix the sidebar"
        );
    }

    #[test]
    fn a_long_first_line_is_cut_at_a_word() {
        let title =
            title_from("Refactor the sidebar into its own crate and move the usage panel too");
        assert_eq!(title, "Refactor the sidebar into its own crate…");
        assert!(title.chars().count() <= TITLE_LENGTH + 1);
    }
}
