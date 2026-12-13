use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, Div, Focusable as _, InteractiveElement as _, IntoElement, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Task, Window, div, point, px,
};
use gpui_base::Textarea;

use std::rc::Rc;

use super::{Prompt, PullPage};
use crate::{
    assets::Icon,
    composer::{self, SendButton},
    frost::{floating_shadow, frosted},
    menu,
    pulls::{self, MergeMethod, Reply, State},
    pulls_page::button,
    theme,
    ui::WindowAction,
};

const PILL: f32 = 48.;
const SEND: f32 = 32.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Send {
    Reply(Reply),
    Merge(MergeMethod),
    Delete(String),
}

pub(super) enum Sending {
    Idle,
    Busy { _task: Task<()> },
    Failed(Send, SharedString),
}

impl PullPage {
    pub(super) fn send(&mut self, send: Send, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.sending, Sending::Busy { .. }) {
            return;
        }
        let body = self.reply.read(cx).value().to_string();
        self.prompt = Prompt::None;
        let (folder, number) = (self.folder.clone(), self.pull.number);
        let request = send.clone();
        let task = cx.spawn_in(window, async move |page, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move {
                    match request {
                        Send::Reply(reply) => pulls::reply(&folder, number, reply, &body),
                        Send::Merge(method) => pulls::merge(&folder, number, method),
                        Send::Delete(id) => pulls::delete_comment(&folder, &id),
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
        });
        self.sending = Sending::Busy { _task: task };
        cx.notify();
    }

    fn failure(&self, failed: impl Fn(&Send) -> bool) -> Option<Div> {
        match &self.sending {
            Sending::Failed(send, why) if failed(send) => Some(
                div()
                    .text_size(px(12.))
                    .text_color(theme::coral())
                    .child(why.clone()),
            ),
            _ => None,
        }
    }

    pub(super) fn reply_box(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let busy = matches!(self.sending, Sending::Busy { .. });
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
            .viewer()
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
        let failure = self.failure(|send| matches!(send, Send::Reply(_) | Send::Delete(_)));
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
        let button = if ready {
            SendButton::Send
        } else {
            SendButton::Disabled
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
                        .child(composer::send_button(
                            SEND,
                            button,
                            comment.clone(),
                            comment,
                        )),
                ),
        )
    }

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

    pub(super) fn merge_control(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.pull.state != State::Open || self.pull.draft {
            return None;
        }
        let busy = matches!(self.sending, Sending::Busy { .. });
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
                                    page.prompt = match page.prompt {
                                        Prompt::MergeMenu => Prompt::None,
                                        _ => Prompt::MergeMenu,
                                    };
                                    cx.notify();
                                }
                            })),
                    )
                    .when(matches!(self.prompt, Prompt::MergeMenu), |wrap| {
                        wrap.child(div().absolute().top_0().right_0().child(menu::popover(
                            "merge-menu",
                            Anchor::TopRight,
                            point(px(0.), px(36.)),
                            230.,
                            cx.listener(|page, _, _, cx| {
                                page.prompt = Prompt::None;
                                cx.notify();
                            }),
                            ways,
                        )))
                    }),
            );
        Some(control)
    }
}
