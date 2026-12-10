//! What the user can do on a pull request's page besides reading it: reply under the conversation with a comment, an
//! approval, or a request for changes, and merge an open pull request. Each runs through gh as the signed-in user off
//! the window's thread, and the page reads the pull request again once it lands.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, Div, Focusable as _, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use gpui_base::Textarea;

use std::rc::Rc;

use super::PullPage;
use crate::{
    assets::Icon,
    composer::{self, ComposerState},
    frost::{floating_shadow, frosted},
    menu,
    pulls::{self, MergeMethod, Reply, State},
    pulls_page::button,
    theme,
    ui::WindowAction,
};

/// The reply pill's height at one line, and its send button's.
const PILL: f32 = 48.;
const SEND: f32 = 32.;

/// Something the page sends through gh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Send {
    Reply(Reply),
    Merge(MergeMethod),
    /// Deletes the comment the page asked to confirm deleting.
    Delete,
}

/// Where the last thing sent stands. A failure stays until the next send, beside the control that sent it.
pub(super) enum Sending {
    Idle,
    Busy,
    Failed(Send, SharedString),
}

impl PullPage {
    pub(super) fn send(&mut self, send: Send, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.sending, Sending::Busy) {
            return;
        }
        let body = self.reply.read(cx).value().to_string();
        let doomed = self.confirm_delete.take();
        if send == Send::Delete && doomed.is_none() {
            return;
        }
        self.merge_menu = false;
        self.sending = Sending::Busy;
        let (folder, number) = (self.folder.clone(), self.pull.number);
        self.send_work = Some(cx.spawn_in(window, async move |page, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move {
                    match send {
                        Send::Reply(reply) => pulls::reply(&folder, number, reply, &body),
                        Send::Merge(method) => pulls::merge(&folder, number, method),
                        Send::Delete => {
                            pulls::delete_comment(&folder, doomed.as_deref().unwrap_or_default())
                        }
                    }
                })
                .await;
            page.update_in(cx, |page, window, cx| {
                match sent {
                    Ok(()) => {
                        page.sending = Sending::Idle;
                        if let Send::Reply(_) = send {
                            page.reply
                                .update(cx, |reply, cx| reply.set_value("", window, cx));
                        }
                        page.load(cx);
                    }
                    Err(error) => {
                        page.sending = Sending::Failed(send, pulls::explain(&error).into())
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Why `failed` went wrong, if it was the last thing sent.
    fn failure(&self, failed: impl Fn(Send) -> bool) -> Option<Div> {
        match &self.sending {
            Sending::Failed(send, why) if failed(*send) => Some(
                div()
                    .text_size(px(12.))
                    .text_color(theme::coral())
                    .child(why.clone()),
            ),
            _ => None,
        }
    }

    /// The box pinned under the conversation, as wide as it: a pill like the thread's reply, whose round button
    /// comments. An open pull request someone else opened can also be approved or have changes requested, under the
    /// pill, which GitHub refuses on your own; a finished one only takes comments.
    pub(super) fn reply_box(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let busy = matches!(self.sending, Sending::Busy);
        let typed = !self.reply.read(cx).value().trim().is_empty();
        let action = |id: &'static str, icon, label, reply: Reply, ready: bool| {
            let ready = ready && !busy;
            button(id, icon, label)
                .when(!ready, |button| button.opacity(0.45).cursor_default())
                .on_click(cx.listener(move |page, _, window, cx| {
                    if ready {
                        page.send(Send::Reply(reply), window, cx);
                    }
                }))
        };
        let yours = self
            .viewer
            .as_deref()
            .is_some_and(|login| login.eq_ignore_ascii_case(&self.pull.author));
        let reviewable = self.pull.state == State::Open && !yours;
        let reviews = reviewable.then(|| {
            [
                action(
                    "request-changes",
                    None,
                    "Request changes",
                    Reply::RequestChanges,
                    typed,
                ),
                action(
                    "approve",
                    Some(Icon::CHECK),
                    "Approve",
                    Reply::Approve,
                    true,
                ),
            ]
        });
        let failure = self.failure(|send| matches!(send, Send::Reply(_) | Send::Delete));
        let under = reviewable || busy || failure.is_some();
        div()
            .flex_none()
            .pt(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.reply_pill(typed && !busy, window, cx))
            .when(under, |reply| {
                reply.child(
                    div()
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(div().flex_1().min_w_0().children(failure))
                        .when(busy, |row| {
                            row.child(div().text_color(theme::text_muted()).child("Sending…"))
                        })
                        .children(reviews.into_iter().flatten()),
                )
            })
    }

    /// The pill the reply is written in, with the button that sends it as a comment.
    fn reply_pill(&self, ready: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.reply.focus_handle(cx).is_focused(window);
        let page = cx.weak_entity();
        let comment: WindowAction = Rc::new(move |window, cx| {
            if ready {
                page.update(cx, |page, cx| {
                    page.send(Send::Reply(Reply::Comment), window, cx)
                })
                .ok();
            }
        });
        let state = ComposerState {
            has_text: ready,
            focused,
            working: false,
        };
        frosted(
            PILL / 2.,
            div()
                .min_h(px(PILL))
                .pl(px(18.))
                .pr(px(8.))
                .flex()
                .items_end()
                .gap(px(8.))
                .rounded(px(PILL / 2.))
                .border_1()
                .border_color(composer::border_color(focused))
                .bg(theme::composer_surface())
                .shadow(vec![floating_shadow()])
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .py(px(13.))
                        .text_size(px(13.5))
                        .line_height(px(20.))
                        .child(self.reply_field(focused, cx)),
                )
                .child(
                    div()
                        .h(px(PILL - 2.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(composer::send_button(SEND, state, comment.clone(), comment)),
                ),
        )
    }

    /// The field the reply is written in. Until it is focused or holds words, a stand-in that looks the same takes its
    /// place: gpui-base's field marks itself changed every time it paints, which would draw the whole page again on
    /// every frame any other part of the window animates.
    fn reply_field(&self, focused: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let field = div().id("reply-field");
        if focused || !self.reply.read(cx).value().is_empty() {
            return field.child(Textarea::new(&self.reply));
        }
        field
            .cursor_text()
            .text_color(theme::text_muted())
            .child("Leave a comment")
            .on_click(cx.listener(|page, _, window, cx| {
                page.reply.update(cx, |reply, cx| reply.focus(window, cx));
                cx.notify();
            }))
    }

    /// The merge button for an open pull request that is not a draft, which offers GitHub's three ways to merge.
    /// Picking one merges at once, so it takes two clicks.
    pub(super) fn merge_control(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.pull.state != State::Open || self.pull.draft {
            return None;
        }
        let busy = matches!(self.sending, Sending::Busy);
        let ways = MergeMethod::ALL.map(|method| {
            menu::item(method.name())
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.send(Send::Merge(method), window, cx);
                }))
                .child(method.name())
                .into_any_element()
        });
        let control = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .children(self.failure(|send| matches!(send, Send::Merge(_))))
            .child(
                div()
                    .relative()
                    .child(
                        button("merge", Some(Icon::PR_MERGED), "Merge")
                            .when(busy, |button| button.opacity(0.45).cursor_default())
                            .on_click(cx.listener(move |page, _, _, cx| {
                                if !busy {
                                    page.merge_menu = !page.merge_menu;
                                    cx.notify();
                                }
                            })),
                    )
                    .when(self.merge_menu, |wrap| {
                        wrap.child(div().absolute().top_0().right_0().child(menu::popover(
                            "merge-menu",
                            Anchor::TopRight,
                            point(px(0.), px(36.)),
                            230.,
                            cx.listener(|page, _, _, cx| {
                                page.merge_menu = false;
                                cx.notify();
                            }),
                            ways,
                        )))
                    }),
            );
        Some(control)
    }
}
