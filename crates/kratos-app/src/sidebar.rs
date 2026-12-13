use std::{path::PathBuf, rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnimationExt as _, AnyElement, App, AppContext as _, Context, Div, Entity, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, Rgba, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Transformation, Window, div, percentage, point, px,
    transparent_black,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    agent::Answer,
    assets::Icon,
    environment,
    frost::drop_shadow,
    keys, menu,
    motion::{self, Glide},
    team::{self, Team, TeamTarget},
    theme,
    threads::{Place, ThreadId},
    ui::{file_name, icon_button},
    working::grid,
};

pub(crate) const WIDTH: f32 = 248.;
const SPINNER: f32 = 12.;

#[derive(Clone, Debug)]
pub(crate) enum RowActivity {
    Idle,
    Working(Rgba),
    Waiting(SharedString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowSelection {
    Normal,
    Active,
}

pub(crate) struct ThreadRow {
    pub(crate) id: ThreadId,
    pub(crate) title: SharedString,
    pub(crate) activity: RowActivity,
    pub(crate) pinned: bool,
    pub(crate) selected: RowSelection,
    pub(crate) folder: PathBuf,
    pub(crate) facts: Facts,
}

#[derive(Clone)]
pub(crate) struct Facts {
    pub(crate) project: SharedString,
    pub(crate) worktree: &'static str,
    pub(crate) model: SharedString,
    pub(crate) mark: Icon,
}

struct Peek {
    title: SharedString,
    facts: Facts,
}

impl Render for Peek {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let fact = |icon: Icon, text: SharedString| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon.render(12., theme::text_faint()))
                .child(div().min_w_0().truncate().child(text))
        };
        let facts = self.facts.clone();
        div()
            .w(px(240.))
            .px(px(12.))
            .py(px(10.))
            .flex()
            .flex_col()
            .gap(px(7.))
            .rounded(px(10.))
            .bg(theme::floating())
            .border_1()
            .border_color(theme::glass_rim())
            .shadow(vec![drop_shadow(18., 40., 0.5)])
            .text_size(px(12.))
            .text_color(theme::text_soft())
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(self.title.clone()),
            )
            .child(fact(Icon::FOLDER, facts.project))
            .child(fact(Icon::MONITOR, environment::machine_name()))
            .child(fact(Icon::BRANCH, facts.worktree.into()))
            .child(fact(facts.mark, facts.model))
    }
}

const PEEK_DELAY: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, Debug)]
pub(crate) enum TeamSidebarAction {
    OpenDialog(TeamTarget),
    Toggle(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum ThreadAction {
    OpenMenu(ThreadId),
    CloseMenu,
    Pin(ThreadId),
    Rename(ThreadId),
    Delete(ThreadId),
    Answer(ThreadId, Answer),
}

#[derive(Clone, Debug)]
pub(crate) enum SidebarAction {
    Search,
    Go(Place),
    ToggleSection(Section),
    NewThreadInProject(PathBuf),
    Team(TeamSidebarAction),
    Thread(ThreadAction),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Section {
    Teams,
    Pinned,
    Threads,
    Project(PathBuf),
}

impl Section {
    fn key(&self) -> SharedString {
        match self {
            Self::Teams => "section-teams".into(),
            Self::Pinned => "section-pinned".into(),
            Self::Threads => "section-threads".into(),
            Self::Project(path) => format!("section-project-{}", path.display()).into(),
        }
    }
}

pub(crate) type OnSidebarAction = Rc<dyn Fn(SidebarAction, &mut Window, &mut App)>;

pub(crate) enum RowMode<'a> {
    Normal,
    Menu(ThreadId),
    Renaming(ThreadId, &'a Entity<TextareaState>),
}

pub(crate) struct SidebarProps<'a> {
    pub(crate) rows: Vec<ThreadRow>,
    pub(crate) mode: RowMode<'a>,
    pub(crate) project_folder: PathBuf,
    pub(crate) scroll: &'a Glide,
    pub(crate) engine: EngineLink,
    pub(crate) folded: &'a [Section],
    pub(crate) teams: &'a [Team],
    pub(crate) open_team: Option<usize>,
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
            .active(|style| style.bg(theme::ink(0.08)))
            .on_click(move |_, window, cx| on_action(action.clone(), window, cx))
    };
    let section = |section: Section,
                   icon: Option<Icon>,
                   title: SharedString,
                   add_folder: Option<PathBuf>,
                   rows: Vec<&ThreadRow>,
                   show_empty: bool| {
        let folded = props.folded.contains(&section);
        let heading = section_heading(section, icon, title, folded, on_action);
        let heading = match add_folder {
            Some(folder) => heading
                .pr(px(2.))
                .child(new_thread_button(folder, on_action)),
            None => heading,
        };
        div().child(heading).when(!folded, |list| {
            list.children(render_rows(rows)).when(show_empty, |list| {
                list.child(
                    div()
                        .px(px(8.))
                        .py(px(6.))
                        .text_size(px(12.5))
                        .text_color(theme::text_faint())
                        .child("No threads yet"),
                )
            })
        })
    };
    let (project_groups, loose_rows) = group_by_project(&unpinned, &props.project_folder);
    let show_loose = !loose_rows.is_empty() || project_groups.is_empty();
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
                    .child(
                        props.scroll.over(
                            div()
                                .id("threads")
                                .track_scroll(&props.scroll.handle)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(team::sidebar_section(
                                    props.teams,
                                    props.open_team,
                                    props.folded.contains(&Section::Teams),
                                    on_action,
                                ))
                                .when(!pinned.is_empty(), |threads| {
                                    threads.child(section(
                                        Section::Pinned,
                                        None,
                                        "Pinned".into(),
                                        None,
                                        pinned,
                                        false,
                                    ))
                                })
                                .children(project_groups.into_iter().map(|(folder, rows)| {
                                    let empty = rows.is_empty() && props.rows.is_empty();
                                    section(
                                        Section::Project(folder.clone()),
                                        Some(Icon::FOLDER),
                                        file_name(&folder),
                                        Some(folder),
                                        rows,
                                        empty,
                                    )
                                }))
                                .when(show_loose, |threads| {
                                    threads.child(section(
                                        Section::Threads,
                                        None,
                                        "Threads".into(),
                                        Some(PathBuf::new()),
                                        loose_rows,
                                        props.rows.is_empty(),
                                    ))
                                }),
                        ),
                    )
                    .child(machine_footer(props.engine, on_action.clone())),
            ),
        )
}

fn group_by_project<'a>(
    rows: &[&'a ThreadRow],
    active_project: &std::path::Path,
) -> (Vec<(PathBuf, Vec<&'a ThreadRow>)>, Vec<&'a ThreadRow>) {
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut loose = Vec::new();
    for &row in rows {
        if row.folder.as_os_str().is_empty() {
            loose.push(row);
        } else if !folders.contains(&row.folder) {
            folders.push(row.folder.clone());
        }
    }
    if !active_project.as_os_str().is_empty() && !folders.iter().any(|each| each == active_project)
    {
        folders.insert(0, active_project.to_path_buf());
    }
    let groups = folders
        .into_iter()
        .map(|folder| {
            let group_rows = rows
                .iter()
                .copied()
                .filter(|row| row.folder == folder)
                .collect();
            (folder, group_rows)
        })
        .collect();
    (groups, loose)
}

fn new_thread_button(folder: PathBuf, on_action: &OnSidebarAction) -> Stateful<Div> {
    let on_action = on_action.clone();
    let id: SharedString = if folder.as_os_str().is_empty() {
        "new-thread-in-project".into()
    } else {
        format!("new-thread-{}", folder.display()).into()
    };
    icon_button(id, 22., 6.)
        .debug_selector(|| "new-thread-in-project".to_owned())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_action(
                SidebarAction::NewThreadInProject(folder.clone()),
                window,
                cx,
            );
        })
        .child(Icon::PLUS.render(13., theme::text_faint()))
}

pub(crate) fn section_heading(
    section: Section,
    icon: Option<Icon>,
    title: SharedString,
    folded: bool,
    on_action: &OnSidebarAction,
) -> Stateful<Div> {
    let on_action = on_action.clone();
    let to = if folded { 0.75 } else { 1. };
    let key = section.key();
    div()
        .id(key.clone())
        .group("section-heading")
        .flex()
        .items_center()
        .gap(px(7.))
        .mt(px(12.))
        .mb(px(2.))
        .px(px(8.))
        .h(px(26.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text_soft()).bg(theme::ink(0.03)))
        .on_click(move |_, window, cx| {
            on_action(SidebarAction::ToggleSection(section.clone()), window, cx)
        })
        .children(icon.map(|icon| icon.render(14., theme::text_faint())))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .child(
            div()
                .when(!folded, |chevron| {
                    chevron
                        .invisible()
                        .group_hover("section-heading", |style| style.visible())
                })
                .child(
                    Icon::CHEVRON_DOWN
                        .render(11., theme::text_faint())
                        .with_animation(
                            SharedString::from(format!("{key}-{folded}")),
                            motion::appear(motion::QUICK_DURATION),
                            move |chevron, turned| {
                                chevron.with_transformation(Transformation::rotate(percentage(
                                    1. + (to - 1.) * turned,
                                )))
                            },
                        ),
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

pub(crate) fn list_row() -> Div {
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

fn tone(thread: &ThreadRow) -> Rgba {
    match (&thread.selected, &thread.activity) {
        (RowSelection::Active, _) | (_, RowActivity::Waiting(_)) => theme::text(),
        (_, RowActivity::Working(_)) => theme::text_soft(),
        (RowSelection::Normal, RowActivity::Idle) => theme::text_muted(),
    }
}

fn question_line(
    id: ThreadId,
    question: &SharedString,
    group: SharedString,
    on_action: &OnSidebarAction,
) -> AnyElement {
    let choice = |label: &'static str, answer: Answer, primary: bool| {
        let on_action = on_action.clone();
        div()
            .id((SharedString::from(format!("answer-{label}")), id as usize))
            .debug_selector(move || format!("answer-{id}-{label}"))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .map(|button| {
                if primary {
                    button
                        .bg(theme::text())
                        .text_color(theme::window())
                        .hover(|style| style.opacity(0.9))
                } else {
                    button
                        .bg(theme::ink(0.08))
                        .text_color(theme::text_soft())
                        .hover(|style| style.bg(theme::ink(0.14)))
                }
            })
            .active(|style| style.opacity(0.8))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_action(
                    SidebarAction::Thread(ThreadAction::Answer(id, answer)),
                    window,
                    cx,
                );
            })
            .child(label)
    };
    div()
        .debug_selector(move || format!("question-{id}"))
        .relative()
        .mt(px(2.))
        .flex()
        .items_center()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(theme::accent())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(one_line(question)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .gap(px(4.))
                .invisible()
                .group_hover(group, |style| style.visible())
                .child(choice("Allow", Answer::Allow, true))
                .child(choice("Deny", Answer::Deny, false)),
        )
        .with_animation(
            SharedString::from(format!("question-{id}-{question}")),
            motion::appear(motion::QUICK_DURATION),
            |line, shown| line.opacity(shown).top(px(3. * (1. - shown))),
        )
        .into_any_element()
}

fn one_line(text: &str) -> SharedString {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or_default();
    if lines.next().is_some() {
        format!("{first} …").into()
    } else {
        first.to_string().into()
    }
}

fn thread_row(
    thread: &ThreadRow,
    props: &SidebarProps<'_>,
    on_action: &OnSidebarAction,
) -> AnyElement {
    let id = thread.id;
    if let RowMode::Renaming(renaming_id, input) = props.mode
        && renaming_id == id
    {
        return list_row()
            .bg(theme::hover())
            .child(div().flex_1().min_w_0().child(Textarea::new(input)))
            .into_any_element();
    }
    let group: SharedString = format!("thread-{id}").into();
    let menu_open = matches!(props.mode, RowMode::Menu(menu_id) if menu_id == id);
    let active = thread.selected == RowSelection::Active;
    let select = on_action.clone();
    let spinner = match thread.activity {
        RowActivity::Working(color) => Some(grid(color, SPINNER)),
        RowActivity::Idle | RowActivity::Waiting(_) => None,
    };
    let line = div()
        .h(px(18.))
        .flex()
        .items_center()
        .gap(px(8.))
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
                .children(spinner),
        );
    let question = match &thread.activity {
        RowActivity::Waiting(asked) => Some(question_line(id, asked, group.clone(), on_action)),
        RowActivity::Idle | RowActivity::Working(_) => None,
    };
    div()
        .relative()
        .child(
            div()
                .id(("thread", id as usize))
                .debug_selector(move || format!("thread-{id}"))
                .group(group.clone())
                .relative()
                .flex()
                .flex_col()
                .px(px(8.))
                .py(px(6.))
                .rounded(px(8.))
                .text_size(px(13.))
                .text_color(tone(thread))
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                .active(|style| style.bg(theme::ink(0.08)))
                .border_1()
                .border_color(transparent_black())
                .when(active || menu_open, |row| {
                    row.bg(theme::ink(0.07)).border_color(theme::ink(0.04))
                })
                .on_click(move |_, window, cx| {
                    select(SidebarAction::Go(Place::Thread(id)), window, cx)
                })
                .when(!menu_open, |row| {
                    let (title, facts) = (thread.title.clone(), thread.facts.clone());
                    row.tooltip_show_delay(PEEK_DELAY).tooltip(move |_, cx| {
                        let peek = Peek {
                            title: title.clone(),
                            facts: facts.clone(),
                        };
                        cx.new(|_| peek).into()
                    })
                })
                .child(line)
                .children(question)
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
    icon_button(("thread-more", id as usize), 24., 6.)
        .absolute()
        .top(px(3.))
        .right(px(4.))
        .when(!menu_open, |button| {
            button
                .opacity(0.)
                .group_hover(group, |style| style.opacity(1.))
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_action(
                SidebarAction::Thread(ThreadAction::OpenMenu(id)),
                window,
                cx,
            );
        })
        .child(Icon::MORE.render(14., theme::text_soft()))
}

fn thread_menu(thread: &ThreadRow, on_action: &OnSidebarAction) -> impl IntoElement {
    let id = thread.id;
    let action_item =
        |label: &'static str, icon: Icon, action: ThreadAction, danger: Option<Rgba>| {
            let on_action = on_action.clone();
            menu::item(label)
                .when_some(danger, Styled::text_color)
                .on_click(move |_, window, cx| on_action(SidebarAction::Thread(action), window, cx))
                .child(icon.render(14., danger.unwrap_or(theme::text_muted())))
                .child(label)
                .into_any_element()
        };
    let dismiss = on_action.clone();
    div().absolute().top_0().right_0().child(menu::popover(
        "thread-menu",
        Anchor::TopRight,
        point(px(-4.), px(32.)),
        180.,
        move |_, window, cx| dismiss(SidebarAction::Thread(ThreadAction::CloseMenu), window, cx),
        [
            action_item(
                if thread.pinned { "Unpin" } else { "Pin" },
                Icon::PIN,
                ThreadAction::Pin(id),
                None,
            ),
            action_item("Rename", Icon::PEN, ThreadAction::Rename(id), None),
            menu::separator().into_any_element(),
            action_item(
                "Delete",
                Icon::TRASH,
                ThreadAction::Delete(id),
                Some(theme::coral()),
            ),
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

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext};

    use super::*;

    struct Host {
        open_team: Option<usize>,
        scroll: Glide,
        answered: Rc<std::cell::RefCell<Vec<(ThreadId, Answer)>>>,
        new_threads: Rc<std::cell::Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = |id, question: Option<&'static str>| ThreadRow {
                id,
                title: "Port the team popup".into(),
                activity: match question {
                    Some(text) => RowActivity::Waiting(SharedString::from(text)),
                    None => RowActivity::Idle,
                },
                pinned: false,
                selected: RowSelection::Normal,
                folder: PathBuf::from("kratos"),
                facts: Facts {
                    project: "kratos".into(),
                    worktree: "Local checkout",
                    model: "Opus 5.5 · High".into(),
                    mark: Icon::CLAUDE,
                },
            };
            let answered = self.answered.clone();
            let new_threads = self.new_threads.clone();
            let on_action: OnSidebarAction = Rc::new(move |action, _, _| match action {
                SidebarAction::Thread(ThreadAction::Answer(id, answer)) => {
                    answered.borrow_mut().push((id, answer));
                }
                SidebarAction::NewThreadInProject(_) => new_threads.set(new_threads.get() + 1),
                _ => {}
            });
            let teams: Vec<Team> = (0..6)
                .map(|_| Team {
                    name: "Night shift".into(),
                    ..Team::default()
                })
                .collect();
            sidebar(
                &SidebarProps {
                    rows: vec![row(1, Some("git push origin main")), row(2, None)],
                    mode: RowMode::Normal,
                    project_folder: PathBuf::from("kratos"),
                    scroll: &self.scroll,
                    engine: EngineLink::On,
                    folded: &[],
                    teams: &teams,
                    open_team: self.open_team,
                },
                &on_action,
            )
        }
    }

    #[test]
    fn group_by_project_omits_projects_until_chosen_and_groups_threads_by_folder() {
        let make = |id: ThreadId, folder: &str| ThreadRow {
            id,
            title: "t".into(),
            activity: RowActivity::Idle,
            pinned: false,
            selected: RowSelection::Normal,
            folder: PathBuf::from(folder),
            facts: Facts {
                project: folder.into(),
                worktree: "Local checkout",
                model: "Opus 5.5 · High".into(),
                mark: Icon::CLAUDE,
            },
        };
        let (groups, loose) = group_by_project(&[], std::path::Path::new(""));
        assert!(groups.is_empty());
        assert!(loose.is_empty());

        let a = make(1, "/work/kratos");
        let b = make(2, "");
        let c = make(3, "/work/other");
        let rows = [&a, &b, &c];
        let (groups, loose) = group_by_project(&rows, std::path::Path::new(""));
        let names: Vec<_> = groups
            .iter()
            .map(|(path, items)| (path.clone(), items.iter().map(|r| r.id).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            names,
            vec![
                (PathBuf::from("/work/kratos"), vec![1]),
                (PathBuf::from("/work/other"), vec![3]),
            ]
        );
        assert_eq!(loose.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn a_multi_line_question_shows_its_first_line_and_marks_the_rest() {
        assert_eq!(one_line("git push origin main"), "git push origin main");
        assert_eq!(
            one_line("cat <<'EOF' > .env.local\nDATABASE_URL=x\nEOF"),
            "cat <<'EOF' > .env.local …"
        );
        assert_eq!(one_line("\n  ls  \n"), "ls");
    }

    #[gpui::test]
    fn a_team_tile_opens_its_crew_and_a_waiting_thread_shows_its_question(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (host, cx) = cx.add_window_view(|_, _| Host {
            open_team: None,
            scroll: Glide::new(),
            answered: Rc::default(),
            new_threads: Rc::default(),
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("crew-Builder").is_none(),
            "a closed team hides its crew"
        );
        let thread = cx
            .debug_bounds("thread-1")
            .expect("the waiting thread is drawn");
        let question = cx
            .debug_bounds("question-1")
            .expect("its question is drawn");
        assert!(
            thread.contains(&question.center()),
            "the question sits inside its row"
        );
        assert!(
            question.top() > thread.top() + px(12.),
            "the question sits under the title"
        );
        assert!(
            cx.debug_bounds("question-2").is_none(),
            "a resting thread asks nothing"
        );
        host.update(cx, |host, cx| {
            host.open_team = Some(0);
            cx.notify();
        });
        cx.run_until_parked();
        let builder = cx
            .debug_bounds("crew-Builder")
            .expect("the open team shows its builder");
        let reviewer = cx.debug_bounds("crew-Reviewer").expect("and its reviewer");
        assert!(
            reviewer.top() > builder.top(),
            "members follow the order of work"
        );
        let next_row = cx.debug_bounds("team-3").expect("the second row of tiles");
        assert!(
            reviewer.top() < next_row.top(),
            "the members open right under their own row of tiles"
        );
    }

    #[gpui::test]
    fn a_waiting_thread_is_answered_from_its_row(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (host, cx) = cx.add_window_view(|_, _| Host {
            open_team: None,
            scroll: Glide::new(),
            answered: Rc::default(),
            new_threads: Rc::default(),
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("thread-1").expect("the waiting thread");
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let deny = cx.debug_bounds("answer-1-Deny").expect("its Deny button");
        assert!(row.contains(&deny.center()), "Deny sits inside the row");
        cx.simulate_click(deny.center(), gpui::Modifiers::none());
        let allow = cx.debug_bounds("answer-1-Allow").expect("its Allow button");
        cx.simulate_click(allow.center(), gpui::Modifiers::none());
        assert_eq!(
            *host.read_with(cx, |host, _| host.answered.borrow().clone()),
            [(1, Answer::Deny), (1, Answer::Allow)]
        );
        assert!(
            cx.debug_bounds("answer-2-Allow").is_none(),
            "a resting thread offers nothing to answer"
        );
    }

    #[gpui::test]
    fn the_plus_on_the_project_heading_starts_a_thread_there(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let (host, cx) = cx.add_window_view(|_, _| Host {
            open_team: None,
            scroll: Glide::new(),
            answered: Rc::default(),
            new_threads: Rc::default(),
        });
        cx.run_until_parked();
        let heading = cx
            .debug_bounds("new-thread-in-project")
            .expect("the plus on the project heading");
        cx.simulate_click(heading.center(), gpui::Modifiers::none());
        assert_eq!(host.read_with(cx, |host, _| host.new_threads.get()), 1);
        assert!(
            cx.debug_bounds("thread-1").is_some(),
            "the click does not fold the section"
        );
    }
}
