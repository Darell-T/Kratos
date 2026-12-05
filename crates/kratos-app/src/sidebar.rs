//! The sidebar: navigation, the thread list, and the machine the threads run on.

use gpui::{
    App, ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{assets::Icon, theme};

pub(crate) const WIDTH: f32 = 248.;
const CARD_RADIUS: f32 = 12.;

#[derive(Clone, Copy)]
enum Status {
    Running,
    Waiting,
    Idle,
    Done,
}

impl Status {
    fn color(self) -> Rgba {
        match self {
            Self::Running => theme::amber(),
            Self::Waiting => theme::coral(),
            Self::Idle => theme::text_faint(),
            Self::Done => theme::green(),
        }
    }
}

struct SampleThread {
    name: &'static str,
    status: Status,
    when: &'static str,
}

/// The A2 mockup's threads, shown until the list loads from the engine.
const SAMPLE_THREADS: [SampleThread; 5] = [
    SampleThread {
        name: "GPUI window demo",
        status: Status::Waiting,
        when: "now",
    },
    SampleThread {
        name: "R5 thread folders",
        status: Status::Running,
        when: "4m",
    },
    SampleThread {
        name: "Grok ACP check",
        status: Status::Idle,
        when: "2h",
    },
    SampleThread {
        name: "Wallpaper under the window",
        status: Status::Idle,
        when: "1d",
    },
    SampleThread {
        name: "LSP code view spike",
        status: Status::Done,
        when: "3d",
    },
];

/// The sidebar is a card of the composer's glass, set on the window's see-through frame.
pub(crate) fn sidebar(
    on_new_thread: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .w(px(WIDTH))
        .flex_none()
        .flex()
        .px(px(8.))
        .pb(px(8.))
        .child(card(on_new_thread))
}

fn card(on_new_thread: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> impl IntoElement {
    div()
        .flex_1()
        // Without this a long thread name widens the card past its column instead of being cut short.
        .min_w_0()
        .flex()
        .flex_col()
        .p(px(6.))
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::glass())
        .child(
            nav_item(Icon::PEN, "New thread", hint("Ctrl N"))
                .bg(theme::hover())
                .text_color(theme::text())
                .id("new-thread")
                .on_click(on_new_thread),
        )
        .child(nav_item(Icon::SEARCH, "Search", hint("Ctrl K")))
        .child(nav_item(Icon::PULL_REQUEST, "Pull requests", div()))
        .child(nav_item(
            Icon::USERS,
            "Teams",
            hint("1 running").text_color(theme::amber()),
        ))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(22.))
                .pb(px(6.))
                .px(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_muted())
                        .child("Threads"),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child("dev-tool"),
                ),
        )
        .children(SAMPLE_THREADS.iter().map(thread_row))
        .child(div().flex_1())
        .child(machine_footer())
}

fn row() -> gpui::Div {
    div()
        .h(px(34.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .rounded(px(7.))
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()))
}

fn nav_item(icon: Icon, label: &'static str, trailing: gpui::Div) -> gpui::Div {
    row()
        .child(icon.render(16., theme::text_soft()))
        .child(div().flex_1().child(label))
        .child(trailing)
}

fn hint(text: &'static str) -> gpui::Div {
    div()
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(text)
}

fn thread_row(thread: &SampleThread) -> impl IntoElement {
    row()
        .child(
            div()
                .size(px(7.))
                .flex_none()
                .rounded_full()
                .bg(thread.status.color()),
        )
        .child(div().flex_1().min_w_0().truncate().child(thread.name))
        .child(hint(thread.when))
}

fn machine_footer() -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .p(px(10.))
        .border_t_1()
        .border_color(theme::divider())
        .child(
            div()
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::badge_border())
                .bg(theme::badge())
                .text_color(theme::amber())
                .font_family(theme::MONO_FONT)
                .text_size(px(11.))
                .child("K"),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child("Local"),
                )
                .child(hint("this machine · engine on")),
        )
        .child(
            div()
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_muted())
                .child(Icon::SETTINGS.render(16., theme::text_muted())),
        )
}
