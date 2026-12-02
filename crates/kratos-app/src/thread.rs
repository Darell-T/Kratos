//! A thread: your messages and the agent's turns so far, and the reply capsule at the bottom.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, InteractiveElement, IntoElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgba,
};

use crate::{
    agent::{self, Act},
    assets::Icon,
    file_icon::FileIcon,
    frost::frosted,
    markdown::Scope,
    theme,
    threads::Entry,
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
    entries: &[Entry],
    transcript: &ScrollHandle,
    scope: &Scope,
    composer: AnyElement,
) -> impl IntoElement {
    let last_turn = entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::Agent(_)));
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .id("transcript")
                .track_scroll(transcript)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(28.))
                .pb(px(12.))
                .px(px(24.))
                .child(
                    div()
                        .w_full()
                        .max_w(px(WIDTH))
                        .flex()
                        .flex_col()
                        .gap(px(18.))
                        .children(entries.iter().enumerate().map(|(index, entry)| {
                            match entry {
                                Entry::You { text, files } => {
                                    bubble(text.clone(), files, index, scope).into_any_element()
                                }
                                Entry::Agent(turn) => {
                                    agent::turn(turn, index, last_turn == Some(index), scope)
                                        .into_any_element()
                                }
                            }
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .justify_center()
                .pt(px(12.))
                .pb(px(20.))
                .px(px(24.))
                .child(div().w_full().max_w(px(WIDTH)).child(composer)),
        )
}

/// One of your messages, in a glass bubble on the right, with the files sent along with it above it, and copy and
/// edit under it while the pointer is over it.
fn bubble(
    text: SharedString,
    files: &[SharedString],
    entry: usize,
    scope: &Scope,
) -> impl IntoElement {
    let group: SharedString = format!("you-{entry}").into();
    div()
        .id(("you", entry))
        .group(group.clone())
        .flex()
        .flex_col()
        .items_end()
        .gap(px(6.))
        .when(!files.is_empty(), |bubble| {
            bubble.child(div().flex().flex_wrap().justify_end().gap(px(6.)).children(
                files.iter().map(|name| {
                    div()
                        .h(px(26.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(8.))
                        .bg(theme::on_glass())
                        .text_size(px(12.))
                        .text_color(theme::text_soft())
                        .child(FileIcon::file(name).render(13.))
                        .child(name.clone())
                }),
            ))
        })
        .child(frosted(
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
        .child(agent::actions(
            entry,
            &[(Icon::COPY, Act::Copy), (Icon::PEN, Act::Edit)],
            false,
            group,
            scope,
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
