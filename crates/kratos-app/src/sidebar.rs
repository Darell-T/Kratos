//! The sidebar: navigation, the pinned threads and the rest, and the machine the threads run on. A thread opens when
//! clicked; its menu pins, renames or deletes it.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    point, px,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    assets::Icon,
    keys, menu,
    motion::Glide,
    theme,
    threads::{Place, ThreadId},
    working::{Mark, working},
};

pub(crate) const WIDTH: f32 = 248.;

/// A thread as the sidebar lists it.
pub(crate) struct Row {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) when: &'static str,
    pub(crate) working: bool,
    /// The color of its working grid: its model's maker's agent color.
    pub(crate) color: Rgba,
    pub(crate) needs_you: bool,
    pub(crate) pinned: bool,
    /// Whether it is the thread on screen.
    pub(crate) current: bool,
}

/// What the sidebar was asked to do.
#[derive(Clone, Copy, Debug)]
pub(crate) enum SideAct {
    NewThread,
    Search,
    /// Go to a place: a thread, Settings, or Pull requests.
    Go(Place),
    /// Open or close a thread's menu.
    Menu(ThreadId),
    CloseMenu,
    Pin(ThreadId),
    Rename(ThreadId),
    Delete(ThreadId),
}

pub(crate) type OnSide = Rc<dyn Fn(SideAct, &mut Window, &mut App)>;

/// What the sidebar shows.
pub(crate) struct Contents<'a> {
    pub(crate) rows: Vec<Row>,
    /// The thread whose menu is open, and the one being renamed with its name box.
    pub(crate) menu: Option<ThreadId>,
    pub(crate) renaming: Option<(ThreadId, &'a Entity<TextareaState>)>,
    pub(crate) project: SharedString,
    pub(crate) scroll: &'a Glide,
    pub(crate) engine: EngineLink,
}

/// Whether the window has found the engine on this machine, which runs real agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineLink {
    Looking,
    On,
    /// Not running, so threads play sample turns.
    Off,
}

/// The sidebar is a flat strip of the composer's glass along the window's left edge.
pub(crate) fn sidebar(contents: Contents, act: OnSide) -> impl IntoElement {
    let (pinned, rest): (Vec<&Row>, Vec<&Row>) = contents.rows.iter().partition(|row| row.pinned);
    let list = |rows: Vec<&Row>| -> Vec<AnyElement> {
        rows.into_iter()
            .map(|row| thread_row(row, &contents, &act))
            .collect()
    };
    let nav = |icon, label, hint_text: &'static str, what: SideAct| {
        let act = act.clone();
        nav_item(icon, label, hint(hint_text))
            .id(label)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(move |_, window, cx| act(what, window, cx))
    };
    div()
        .w(px(WIDTH))
        .flex_none()
        .flex()
        .bg(theme::rail())
        .child(
            div()
                .flex_1()
                // Without this a long thread name widens the sidebar past its column instead of being cut short.
                .min_w_0()
                .flex()
                .flex_col()
                .p(px(6.))
                .child(nav(
                    Icon::PEN,
                    "New thread",
                    keys::label("New thread"),
                    SideAct::NewThread,
                ))
                .child(nav(
                    Icon::SEARCH,
                    "Search",
                    keys::label("Search threads, files and actions"),
                    SideAct::Search,
                ))
                .child(nav(
                    Icon::PULL_REQUEST,
                    "Pull requests",
                    "",
                    SideAct::Go(Place::PullRequests),
                ))
                .child(nav_item(Icon::USERS, "Teams", hint("Soon")).opacity(0.55))
                .child(
                    contents.scroll.over(
                        div()
                            .id("threads")
                            .track_scroll(&contents.scroll.handle)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(!pinned.is_empty(), |threads| {
                                threads
                                    .child(heading("Pinned", None))
                                    .children(list(pinned))
                            })
                            .child(heading("Threads", Some(contents.project.clone())))
                            .children(list(rest)),
                    ),
                )
                .child(machine_footer(contents.engine, act.clone())),
        )
}

fn heading(text: &'static str, trailing: Option<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .pt(px(20.))
        .pb(px(6.))
        .px(px(10.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_muted())
                .child(text),
        )
        .children(trailing.map(|trailing| {
            div()
                .min_w_0()
                .truncate()
                .font_family(theme::MONO_FONT)
                .text_size(px(11.))
                .text_color(theme::text_faint())
                .child(trailing)
        }))
}

fn row() -> Div {
    div()
        .h(px(34.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(10.))
        .rounded(px(7.))
        .text_color(theme::text_soft())
}

fn nav_item(icon: Icon, label: &'static str, trailing: Div) -> Div {
    row()
        .child(icon.render(16., theme::text_soft()))
        .child(div().flex_1().child(label))
        .child(trailing)
}

fn hint(text: &'static str) -> Div {
    div()
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(text)
}

/// A thread: its name, then the thinking animation while an agent works in it, "Needs you" while it waits on you,
/// or how long ago it was active. Its menu button shows under the pointer.
fn thread_row(thread: &Row, contents: &Contents, act: &OnSide) -> AnyElement {
    let id = thread.id;
    if let Some((_, input)) = contents.renaming.filter(|(renaming, _)| *renaming == id) {
        return row()
            .bg(theme::hover())
            .child(div().flex_1().min_w_0().child(Textarea::new(input)))
            .into_any_element();
    }
    let group: SharedString = format!("thread-{id}").into();
    let menu_open = contents.menu == Some(id);
    let open = act.clone();
    let status = if thread.working {
        working(Mark::Mori, thread.color, 16.).into_any_element()
    } else if thread.needs_you {
        div()
            .text_size(px(11.))
            .text_color(theme::text())
            .child("Needs you")
            .into_any_element()
    } else {
        hint(thread.when).into_any_element()
    };
    div()
        .relative()
        .child(
            row()
                .id(("thread", id as usize))
                .group(group.clone())
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .when(thread.current || menu_open, |row| row.bg(theme::hover()))
                .when(thread.current || thread.needs_you, |row| {
                    row.text_color(theme::text())
                })
                .on_click(move |_, window, cx| open(SideAct::Go(Place::Thread(id)), window, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(thread.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .when(!menu_open, |status| {
                            status.group_hover(group.clone(), |style| style.invisible())
                        })
                        .when(menu_open, |status| status.invisible())
                        .child(status),
                )
                .child(more_button(id, menu_open, group, act)),
        )
        .when(menu_open, |wrap| wrap.child(thread_menu(thread, act)))
        .into_any_element()
}

/// The button that opens a thread's menu, laid over the end of its row.
fn more_button(id: ThreadId, menu_open: bool, group: SharedString, act: &OnSide) -> Stateful<Div> {
    let act = act.clone();
    div()
        .id(("thread-more", id as usize))
        .absolute()
        .right(px(4.))
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        // See-through rather than hidden, so a click that lands before the hover draws still opens the menu.
        .when(!menu_open, |button| {
            button
                .opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
        })
        .hover(|style| style.bg(theme::hover()))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            act(SideAct::Menu(id), window, cx);
        })
        .child(Icon::MORE.render(14., theme::text_soft()))
}

fn thread_menu(thread: &Row, act: &OnSide) -> impl IntoElement {
    let id = thread.id;
    let item = |name: &'static str, icon: Icon, what: SideAct| {
        let act = act.clone();
        menu::item(name)
            .on_click(move |_, window, cx| act(what, window, cx))
            .child(icon.render(14., theme::text_muted()))
            .child(name)
            .into_any_element()
    };
    let dismiss = act.clone();
    div().absolute().top_0().right_0().child(menu::popover(
        "thread-menu",
        Anchor::TopRight,
        point(px(-4.), px(32.)),
        180.,
        move |_, window, cx| dismiss(SideAct::CloseMenu, window, cx),
        [
            item(
                if thread.pinned { "Unpin" } else { "Pin" },
                Icon::PIN,
                SideAct::Pin(id),
            ),
            item("Rename", Icon::PEN, SideAct::Rename(id)),
            menu::separator().into_any_element(),
            {
                let act = act.clone();
                menu::item("Delete")
                    .text_color(theme::coral())
                    .on_click(move |_, window, cx| act(SideAct::Delete(id), window, cx))
                    .child(Icon::TRASH.render(14., theme::coral()))
                    .child("Delete")
                    .into_any_element()
            },
        ],
    ))
}

fn machine_footer(engine: EngineLink, act: OnSide) -> impl IntoElement {
    let status = match engine {
        EngineLink::Looking => hint("this machine · finding the engine…"),
        EngineLink::On => hint("this machine · engine on"),
        EngineLink::Off => hint("engine off · showing samples").text_color(theme::coral()),
    };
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
                .text_color(theme::accent())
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
                .child(status),
        )
        .child(
            div()
                .id("settings")
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .on_click(move |_, window, cx| act(SideAct::Go(Place::Settings), window, cx))
                .child(Icon::SETTINGS.render(16., theme::text_muted())),
        )
}
