use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Transformation, Window, div, percentage, point, px,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    assets::Icon,
    keys, menu,
    motion::{self, Glide},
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
    Team(Option<usize>),
    Go(Place),
    OpenMenu(ThreadId),
    CloseMenu,
    Pin(ThreadId),
    Rename(ThreadId),
    Delete(ThreadId),
    ToggleSection(Section),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Pinned,
    Threads,
}

pub(crate) type OnSidebarAction = Rc<dyn Fn(SidebarAction, &mut Window, &mut App)>;

pub(crate) struct SidebarProps<'a> {
    pub(crate) rows: Vec<ThreadRow>,
    pub(crate) open_menu: Option<ThreadId>,
    pub(crate) renaming: Option<(ThreadId, &'a Entity<TextareaState>)>,
    pub(crate) project: SharedString,
    pub(crate) scroll: &'a Glide,
    pub(crate) engine: EngineLink,
    pub(crate) folded: &'a [Section],
    pub(crate) teams: Vec<SharedString>,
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
            .enumerate()
            .map(|(order, row)| {
                motion::rise_in(
                    div().child(thread_row(row, props, on_action)),
                    ("thread-row-in", row.id as usize),
                    order,
                )
                .into_any_element()
            })
            .collect()
    };
    let nav_button = |icon, label, shortcut: &'static str, action: SidebarAction| {
        let on_action = on_action.clone();
        nav_item(icon, label, shortcut_chip(shortcut))
            .id(label)
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(move |_, window, cx| on_action(action, window, cx))
    };
    let section = |section: Section, title: SharedString, rows: Vec<&ThreadRow>| {
        let folded = props.folded.contains(&section);
        div()
            .child(section_heading(section, title, folded, on_action))
            .when(!folded, |list| list.children(render_rows(rows)))
    };
    let panel = div()
        .flex_1()
        .min_w_0()
        .flex()
        .rounded(px(12.))
        .bg(theme::sidebar_tint());
    div()
        .w(px(WIDTH))
        .flex_none()
        .flex()
        .pl(px(8.))
        .pr(px(6.))
        .pb(px(8.))
        .child(
            panel.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme::ink(0.07))
                    .bg(theme::ink(0.025))
                    .overflow_hidden()
                    .p(px(6.))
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
                    .child(nav_button(
                        Icon::USERS,
                        "Teams",
                        "",
                        SidebarAction::Team(None),
                    ))
                    .children(team_rows(&props.teams, on_action))
                    .child(
                        props.scroll.over(
                            div()
                                .id("threads")
                                .track_scroll(&props.scroll.handle)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .when(!pinned.is_empty(), |threads| {
                                    threads.child(section(Section::Pinned, "Pinned".into(), pinned))
                                })
                                .child(section(Section::Threads, props.project.clone(), unpinned)),
                        ),
                    )
                    .child(machine_footer(props.engine, on_action.clone())),
            ),
        )
}

fn team_rows(teams: &[SharedString], on_action: &OnSidebarAction) -> Vec<AnyElement> {
    teams
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let open = on_action.clone();
            list_row()
                .id(("team", at))
                .pl(px(33.))
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .on_click(move |_, window, cx| open(SidebarAction::Team(Some(at)), window, cx))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .into_any_element()
        })
        .collect()
}

fn section_heading(
    section: Section,
    title: SharedString,
    folded: bool,
    on_action: &OnSidebarAction,
) -> Stateful<Div> {
    let on_action = on_action.clone();
    let (from, to) = if folded { (1., 0.75) } else { (0.75, 1.) };
    div()
        .id(("section", section as usize))
        .group("section-heading")
        .flex()
        .items_center()
        .gap(px(4.))
        .mt(px(12.))
        .mb(px(2.))
        .px(px(8.))
        .h(px(24.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text_soft()))
        .on_click(move |_, window, cx| on_action(SidebarAction::ToggleSection(section), window, cx))
        .child(div().min_w_0().truncate().child(title))
        .child(
            Icon::CHEVRON_DOWN
                .render(11., theme::text_faint())
                .with_animation(
                    SharedString::from(format!("section-{section:?}-{folded}")),
                    motion::appear(motion::QUICK_DURATION),
                    move |chevron, turned| {
                        chevron.with_transformation(Transformation::rotate(percentage(
                            from + (to - from) * turned,
                        )))
                    },
                ),
        )
}

fn shortcut_chip(keys: &'static str) -> Div {
    if keys.is_empty() {
        return div();
    }
    div()
        .px(px(5.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::ink(0.08))
        .bg(theme::ink(0.03))
        .font_family(theme::MONO_FONT)
        .text_size(px(10.))
        .text_color(theme::text_muted())
        .child(keys)
}

fn list_row() -> Div {
    div()
        .h(px(30.))
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(8.))
        .rounded(px(7.))
        .text_size(px(13.5))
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
    let (status, color) = match engine {
        EngineLink::Looking => ("finding the engine…", theme::text_muted()),
        EngineLink::On => ("engine on", theme::text_muted()),
        EngineLink::Off => ("engine off", theme::coral()),
    };
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .px(px(6.))
        .pt(px(6.))
        .child(
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::badge_border())
                .bg(theme::badge())
                .text_color(theme::text())
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("K"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(px(5.))
                .text_size(px(13.))
                .child(div().font_weight(FontWeight::MEDIUM).child("Local"))
                .child(div().text_color(theme::text_faint()).child("·"))
                .child(div().truncate().text_color(color).child(status)),
        )
        .child(
            icon_button("settings", 28., 7.)
                .on_click(move |_, window, cx| {
                    on_action(SidebarAction::Go(Place::Settings), window, cx);
                })
                .child(Icon::SETTINGS.render(15., theme::text_muted())),
        )
}
