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
    ui::icon_button,
    working::{Mark, working},
};

pub(crate) const WIDTH: f32 = 248.;

pub(crate) struct ThreadRow {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) timestamp: &'static str,
    pub(crate) working: bool,
    pub(crate) agent_color: Rgba,
    pub(crate) needs_input: bool,
    pub(crate) pinned: bool,
    pub(crate) active: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SidebarAction {
    Search,
    Go(Place),
    OpenMenu(ThreadId),
    CloseMenu,
    Pin(ThreadId),
    Rename(ThreadId),
    Delete(ThreadId),
}

pub(crate) type OnSidebarAction = Rc<dyn Fn(SidebarAction, &mut Window, &mut App)>;

pub(crate) struct SidebarProps<'a> {
    pub(crate) rows: Vec<ThreadRow>,
    pub(crate) open_menu: Option<ThreadId>,
    pub(crate) renaming: Option<(ThreadId, &'a Entity<TextareaState>)>,
    pub(crate) project: SharedString,
    pub(crate) scroll: &'a Glide,
    pub(crate) engine: EngineLink,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EngineLink {
    Looking,
    On,
    Off,
}

pub(crate) fn sidebar(props: &SidebarProps<'_>, on_action: &OnSidebarAction) -> Div {
    let (pinned, unpinned): (Vec<&ThreadRow>, Vec<&ThreadRow>) =
        props.rows.iter().partition(|row| row.pinned);
    let render_rows = |rows: Vec<&ThreadRow>| -> Vec<AnyElement> {
        rows.into_iter()
            .map(|row| thread_row(row, props, on_action))
            .collect()
    };
    let nav_button = |icon, label, shortcut: &'static str, action: SidebarAction| {
        let on_action = on_action.clone();
        nav_item(icon, label, hint(shortcut))
            .id(label)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(move |_, window, cx| on_action(action, window, cx))
    };
    div().w(px(WIDTH)).flex_none().flex().child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .p(px(8.))
            .child(nav_button(
                Icon::PEN,
                "New thread",
                keys::label("New thread"),
                SidebarAction::Go(Place::Home),
            ))
            .child(nav_button(
                Icon::SEARCH,
                "Search",
                keys::label("Search threads, files and actions"),
                SidebarAction::Search,
            ))
            .child(nav_button(
                Icon::PULL_REQUEST,
                "Pull requests",
                "",
                SidebarAction::Go(Place::PullRequests),
            ))
            .child(nav_item(Icon::USERS, "Teams", hint("Soon")).opacity(0.55))
            .child(
                props.scroll.over(
                    div()
                        .id("threads")
                        .track_scroll(&props.scroll.handle)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .when(!pinned.is_empty(), |threads| {
                            threads
                                .child(section_heading("Pinned", None))
                                .children(render_rows(pinned))
                        })
                        .child(section_heading("Threads", Some(props.project.clone())))
                        .children(render_rows(unpinned)),
                ),
            )
            .child(machine_footer(props.engine, on_action.clone())),
    )
}

fn section_heading(text: &'static str, trailing: Option<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .pt(px(16.))
        .pb(px(4.))
        .px(px(8.))
        .child(
            div()
                .text_size(px(11.))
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

fn list_row() -> Div {
    div()
        .h(px(30.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(8.))
        .rounded(px(6.))
        .text_color(theme::text_soft())
}

fn nav_item(icon: Icon, label: &'static str, trailing: Div) -> Div {
    list_row()
        .child(icon.render(15., theme::text_soft()))
        .child(div().flex_1().child(label))
        .child(trailing)
}

fn hint(text: &'static str) -> Div {
    div()
        .text_size(px(11.))
        .text_color(theme::text_muted())
        .child(text)
}

fn thread_row(
    thread: &ThreadRow,
    props: &SidebarProps<'_>,
    on_action: &OnSidebarAction,
) -> AnyElement {
    let id = thread.id;
    if let Some((_, input)) = props.renaming.filter(|(renaming, _)| *renaming == id) {
        return list_row()
            .bg(theme::hover())
            .child(div().flex_1().min_w_0().child(Textarea::new(input)))
            .into_any_element();
    }
    let group: SharedString = format!("thread-{id}").into();
    let menu_open = props.open_menu == Some(id);
    let select = on_action.clone();
    let status = if thread.working {
        working(Mark::Mori, thread.agent_color, 16.).into_any_element()
    } else if thread.needs_input {
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(11.))
            .text_color(theme::accent())
            .child(div().size(px(6.)).rounded_full().bg(theme::accent()))
            .child("Needs you")
            .into_any_element()
    } else {
        hint(thread.timestamp).into_any_element()
    };
    div()
        .relative()
        .child(
            list_row()
                .id(("thread", id as usize))
                .group(group.clone())
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()))
                .when(thread.active || menu_open, |row| row.bg(theme::hover()))
                .when(thread.active || thread.needs_input, |row| {
                    row.text_color(theme::text())
                })
                .on_click(move |_, window, cx| {
                    select(SidebarAction::Go(Place::Thread(id)), window, cx)
                })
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
                            status.group_hover(group.clone(), Styled::invisible)
                        })
                        .when(menu_open, Styled::invisible)
                        .child(status),
                )
                .child(more_button(id, menu_open, group, on_action)),
        )
        .when(menu_open, |wrap| wrap.child(thread_menu(thread, on_action)))
        .into_any_element()
}

fn more_button(
    id: ThreadId,
    menu_open: bool,
    group: SharedString,
    on_action: &OnSidebarAction,
) -> Stateful<Div> {
    let on_action = on_action.clone();
    icon_button(("thread-more", id as usize), 26., 6.)
        .absolute()
        .right(px(4.))
        .when(!menu_open, |button| {
            button
                .opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_action(SidebarAction::OpenMenu(id), window, cx);
        })
        .child(Icon::MORE.render(14., theme::text_soft()))
}

fn thread_menu(thread: &ThreadRow, on_action: &OnSidebarAction) -> impl IntoElement {
    let id = thread.id;
    let action_item = |label: &'static str, icon: Icon, action: SidebarAction| {
        let on_action = on_action.clone();
        menu::item(label)
            .on_click(move |_, window, cx| on_action(action, window, cx))
            .child(icon.render(14., theme::text_muted()))
            .child(label)
            .into_any_element()
    };
    let dismiss = on_action.clone();
    div().absolute().top_0().right_0().child(menu::popover(
        "thread-menu",
        Anchor::TopRight,
        point(px(-4.), px(32.)),
        180.,
        move |_, window, cx| dismiss(SidebarAction::CloseMenu, window, cx),
        [
            action_item(
                if thread.pinned { "Unpin" } else { "Pin" },
                Icon::PIN,
                SidebarAction::Pin(id),
            ),
            action_item("Rename", Icon::PEN, SidebarAction::Rename(id)),
            menu::separator().into_any_element(),
            {
                let on_action = on_action.clone();
                menu::item("Delete")
                    .text_color(theme::coral())
                    .on_click(move |_, window, cx| {
                        on_action(SidebarAction::Delete(id), window, cx);
                    })
                    .child(Icon::TRASH.render(14., theme::coral()))
                    .child("Delete")
                    .into_any_element()
            },
        ],
    ))
}

fn machine_footer(engine: EngineLink, on_action: OnSidebarAction) -> impl IntoElement {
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
                .rounded_full()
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
            icon_button("settings", 32., 7.)
                .on_click(move |_, window, cx| {
                    on_action(SidebarAction::Go(Place::Settings), window, cx);
                })
                .child(Icon::SETTINGS.render(16., theme::text_muted())),
        )
}
