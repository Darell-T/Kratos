use std::rc::Rc;

use gpui::{App, AppContext, Context, Entity, Focusable, IntoElement, SharedString, Window};
use gpui_base::input::InputEvent;

use super::Shell;
use crate::{
    environment::Environment,
    pull_page::PullPage,
    pulls::PullRequest,
    pulls_page::{DraggedPull, Opening, PullsPage},
    saved::Look,
    sheet::View,
    sidebar::{
        self, Facts, OnSidebarAction, Section, SidebarAction, SidebarProps, TeamCard, ThreadRow,
    },
    team::Team,
    threads::{Place, Tab, Thread, ThreadId},
    title_bar::{OnDropPull, TabAction, TabIcon, TabItem, TitleBarProps},
    ui,
};

#[derive(Debug, PartialEq, Eq)]
enum ScreenChange {
    Changed,
    Unchanged,
}

impl Shell {
    pub(super) fn navigate_to(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if place == Place::PullRequests {
            self.pulls.update(cx, PullsPage::opened);
        }
        if let Some(index) = self.tabs.iter().position(|tab| tab.place() == place) {
            self.active = index;
        } else {
            self.tabs[self.active].go(place);
        }
        self.sync_after_navigation(window, cx);
    }

    pub(super) fn sync_after_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_scroll.scroll_to_item(self.active);
        self.thread_menu = None;
        if matches!(self.panes.view, Some(View::Diff { .. })) {
            self.panes.view = None;
        }
        self.transcript.scroll_to_bottom();
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_pull(
        &mut self,
        pull: PullRequest,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = Place::PullRequest(pull.number);
        let existing_index = self
            .pull_pages
            .iter()
            .position(|page| page.read(cx).pull().number == pull.number);
        let matching_project = existing_index
            .filter(|&index| self.pull_pages[index].read(cx).folder() == self.project);
        if matching_project.is_none() {
            let (folder, style) = (self.project.clone(), self.code_style.clone());
            let page = cx.new(|cx| PullPage::new(folder, pull, style, window, cx));
            match existing_index {
                Some(index) => self.pull_pages[index] = page,
                None => self.pull_pages.push(page),
            }
        }
        match open_in_tabs(&mut self.tabs, &mut self.active, place, opening) {
            ScreenChange::Changed => self.sync_after_navigation(window, cx),
            ScreenChange::Unchanged => cx.notify(),
        }
    }

    pub(super) fn sync_pulls_in_tabs(&self, cx: &mut Context<Self>) {
        let numbers = self
            .tabs
            .iter()
            .filter_map(|tab| match tab.place() {
                Place::PullRequest(number) => Some(number),
                _ => None,
            })
            .collect();
        self.pulls
            .update(cx, |page, cx| page.set_in_tabs(numbers, cx));
    }

    pub(super) fn pull_page(&self, number: u32, cx: &App) -> Option<&Entity<PullPage>> {
        self.pull_pages
            .iter()
            .find(|page| page.read(cx).pull().number == number)
    }

    pub(super) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(Tab::new(Place::Home));
        self.active = self.tabs.len() - 1;
        self.sync_after_navigation(window, cx);
    }

    pub(super) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            self.tabs[0] = Tab::new(Place::Home);
        } else if index < self.tabs.len() {
            self.tabs.remove(index);
            if self.active >= index && self.active > 0 {
                self.active -= 1;
            }
        }
        self.sync_after_navigation(window, cx);
    }

    fn handle_tab_action(
        &mut self,
        index: usize,
        action: TabAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TabAction::Select => {
                self.active = index.min(self.tabs.len() - 1);
                self.sync_after_navigation(window, cx);
            }
            TabAction::Close => self.close_tab(index, window, cx),
        }
    }

    fn handle_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // #lizard forgives
        match action {
            SidebarAction::Search => self.open_palette(window, cx),
            SidebarAction::Team(editing) => self.open_team(editing, window, cx),
            SidebarAction::ToggleTeam(at) => {
                self.open_team = (self.open_team != Some(at)).then_some(at);
            }
            SidebarAction::Go(place) => self.navigate_to(place, window, cx),
            SidebarAction::OpenMenu(id) => {
                self.thread_menu = (self.thread_menu != Some(id)).then_some(id);
            }
            SidebarAction::CloseMenu => self.thread_menu = None,
            SidebarAction::Pin(id) => self.toggle_pin(id, cx),
            SidebarAction::Rename(id) => self.start_rename(id, window, cx),
            SidebarAction::Delete(id) => self.delete_thread(id, window, cx),
            SidebarAction::Answer(id, answer) => self.answer_waiting(id, answer, cx),
            SidebarAction::ToggleSection(section) => self.fold_sidebar_section(section),
            SidebarAction::NewThreadInProject(folder) => {
                self.new_thread_in_project(folder, window, cx)
            }
        }
        cx.notify();
    }

    fn fold_sidebar_section(&mut self, section: Section) {
        match self.folded_sections.iter().position(|s| *s == section) {
            Some(at) => drop(self.folded_sections.remove(at)),
            None => self.folded_sections.push(section),
        }
    }

    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.thread_menu = None;
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            return;
        };
        let input = cx.new(|cx| {
            let mut state = ui::textarea((1, 1), "", window, cx).submit_on_enter(true);
            state.set_value(title, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
            state
        });
        cx.subscribe_in(
            &input,
            window,
            |shell, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    shell.finish_rename(true, window, cx);
                }
            },
        )
        .detach();
        self.renaming = Some((id, input));
    }

    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, input)) = self.renaming.take() else {
            return;
        };
        let title = input.read(cx).value().trim().to_owned();
        if commit
            && !title.is_empty()
            && let Some(thread) = self.thread_mut(id)
        {
            thread.title = title.into();
            self.remember_look(id, cx);
        }
        if input.focus_handle(cx).is_focused(window) {
            let active = self.active_input().clone();
            active.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn new_thread_in_project(
        &mut self,
        folder: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_project(folder, cx);
        self.navigate_to(Place::Home, window, cx);
        self.message.update(cx, |state, cx| state.focus(window, cx));
    }

    fn toggle_pin(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.thread_menu = None;
        if let Some(thread) = self.thread_mut(id) {
            thread.pinned ^= true;
        }
        self.remember_look(id, cx);
    }

    fn remember_look(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(remote) = thread.engine.as_ref() else {
            return;
        };
        let look = Look {
            title: Some(thread.title.to_string()),
            pinned: thread.pinned,
        };
        self.looks.insert(remote.as_str().to_owned(), look);
        self.schedule_save(cx);
    }

    fn delete_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.thread_menu = None;
        let remote = self.thread(id).and_then(|thread| thread.engine.clone());
        if let (Some(engine), Some(remote)) = (self.engine.connected().cloned(), remote) {
            self.looks.remove(remote.as_str());
            self.schedule_save(cx);
            cx.background_spawn(async move {
                if let Err(error) = engine.archive(&remote) {
                    eprintln!("kratos: the thread was not archived: {error}");
                }
            })
            .detach();
        }
        self.threads.retain(|thread| thread.id != id);
        for tab in &mut self.tabs {
            tab.forget(id);
        }
        self.sync_after_navigation(window, cx);
    }

    fn tab_title_and_icon(&self, place: Place, cx: &App) -> (SharedString, TabIcon) {
        match place {
            Place::Home => (
                "New thread".into(),
                TabIcon::Provider(self.model.subscription),
            ),
            Place::Settings => ("Settings".into(), TabIcon::Settings),
            Place::PullRequests => ("Pull requests".into(), TabIcon::PullRequests),
            Place::PullRequest(number) => (
                self.pull_page(number, cx).map_or_else(
                    || format!("#{number}").into(),
                    |page| format!("#{number} {}", page.read(cx).pull().title).into(),
                ),
                TabIcon::PullRequests,
            ),
            Place::Thread(id) => self.thread(id).map_or_else(
                || {
                    (
                        "New thread".into(),
                        TabIcon::Provider(self.model.subscription),
                    )
                },
                |thread| (thread.title.clone(), thread_tab_icon(thread)),
            ),
        }
    }

    pub(super) fn title_bar_props(&self, window: &Window, cx: &Context<Self>) -> TitleBarProps {
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let (title, icon) = self.tab_title_and_icon(tab.place(), cx);
                TabItem {
                    title,
                    icon,
                    active: index == self.active,
                }
            })
            .collect();
        let active_tab = &self.tabs[self.active];
        TitleBarProps {
            is_fullscreen: window.is_fullscreen(),
            tab_scroll: self.tab_scroll.clone(),
            tabs,
            on_tab: Self::callback2(cx, Self::handle_tab_action),
            new_tab: Self::action(cx, Self::new_tab),
            back: active_tab.can_go_back().then(|| {
                Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].back();
                    shell.sync_after_navigation(window, cx);
                })
            }),
            forward: active_tab.can_go_forward().then(|| {
                Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].forward();
                    shell.sync_after_navigation(window, cx);
                })
            }),
            sidebar: (
                self.sidebar_open,
                Self::action(cx, |shell, _, _| shell.sidebar_open = !shell.sidebar_open),
            ),
            session: self.current().is_some().then(|| {
                (
                    self.is_card_visible(),
                    Self::action(cx, |shell, _, _| shell.toggle_card()),
                )
            }),
            terminal: (
                self.panes.terminal_open,
                Self::action(cx, Self::toggle_terminal),
            ),
            usage: self.usage.clone(),
            drop_pull: cx.has_active_drag().then(|| {
                let shell = cx.weak_entity();
                let on_drop: OnDropPull = Rc::new(move |DraggedPull(pull), window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            shell.open_pull(pull.clone(), Opening::InFront, window, cx);
                        })
                        .ok();
                });
                on_drop
            }),
        }
    }

    pub(super) fn render_sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let active_id = self.current().map(|thread| thread.id);
        let rows = self
            .threads
            .iter()
            .map(|thread| ThreadRow {
                id: thread.id,
                title: thread.title.clone(),
                working: thread.is_working(),
                agent_color: self.appearance.agent_colors.rgb(thread.model.maker),
                question: thread.question(),
                pinned: thread.pinned,
                active: active_id == Some(thread.id),
                folder: thread.folder.clone(),
                facts: Facts {
                    project: if thread.project.is_empty() {
                        "No project".into()
                    } else {
                        thread.project.clone()
                    },
                    worktree: Environment::worktree_label(thread.worktree),
                    model: format!("{} · {}", thread.model.name, thread.effort.name()).into(),
                    mark: thread.model.maker.mark(),
                },
            })
            .collect();
        let on_action: OnSidebarAction = Self::callback(cx, Self::handle_sidebar_action);
        sidebar::sidebar(
            &SidebarProps {
                rows,
                open_menu: self.thread_menu,
                renaming: self.renaming.as_ref().map(|(id, input)| (*id, input)),
                project_folder: self.project.clone(),
                scroll: &self.sidebar_scroll,
                engine: self.engine.link_status(),
                folded: &self.folded_sections,
                teams: self.teams.iter().map(team_card).collect(),
                open_team: self.open_team,
            },
            &on_action,
        )
    }
}

fn team_card(team: &Team) -> TeamCard {
    TeamCard {
        name: team.name.clone(),
        initial: team.initial(),
        picture: team.picture.clone(),
        members: team
            .members()
            .into_iter()
            .map(|(seat, model)| (seat.label(), model.name))
            .collect(),
    }
}

fn thread_tab_icon(thread: &Thread) -> TabIcon {
    let provider = thread.model.subscription;
    if thread.is_working() {
        TabIcon::Working(provider)
    } else if thread.needs_you() {
        TabIcon::NeedsYou(provider)
    } else {
        TabIcon::Provider(provider)
    }
}

fn open_in_tabs(
    tabs: &mut Vec<Tab>,
    active: &mut usize,
    place: Place,
    opening: Opening,
) -> ScreenChange {
    let existing = tabs.iter().position(|tab| tab.place() == place);
    match (opening, existing) {
        (Opening::Here, _) => tabs[*active].go(place),
        (Opening::Behind, Some(_)) => return ScreenChange::Unchanged,
        (Opening::Behind, None) => {
            tabs.push(Tab::new(place));
            return ScreenChange::Unchanged;
        }
        (Opening::InFront, Some(index)) => *active = index,
        (Opening::InFront, None) => {
            tabs.push(Tab::new(place));
            *active = tabs.len() - 1;
        }
    }
    ScreenChange::Changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab_places(tabs: &[Tab]) -> Vec<Place> {
        tabs.iter().map(Tab::place).collect()
    }

    #[test]
    fn opening_here_navigates_active_tab_and_preserves_back_history() {
        let mut tabs = vec![Tab::new(Place::Home), Tab::new(Place::PullRequests)];
        let mut active = 1;
        let change = open_in_tabs(&mut tabs, &mut active, Place::PullRequest(7), Opening::Here);
        assert_eq!(change, ScreenChange::Changed);
        assert_eq!(
            (tab_places(&tabs), active),
            (vec![Place::Home, Place::PullRequest(7)], 1)
        );
        tabs[1].back();
        assert_eq!(tabs[1].place(), Place::PullRequests);
    }

    #[test]
    fn opening_behind_deduplicates_tabs_without_switching_focus() {
        let mut tabs = vec![Tab::new(Place::PullRequests)];
        let mut active = 0;
        for number in [3, 4, 3] {
            let change = open_in_tabs(
                &mut tabs,
                &mut active,
                Place::PullRequest(number),
                Opening::Behind,
            );
            assert_eq!(change, ScreenChange::Unchanged);
        }
        assert_eq!(
            (tab_places(&tabs), active),
            (
                vec![
                    Place::PullRequests,
                    Place::PullRequest(3),
                    Place::PullRequest(4),
                ],
                0
            )
        );
    }

    #[test]
    fn opening_in_front_reuses_existing_tab_or_appends_one() {
        let mut tabs = vec![
            Tab::new(Place::PullRequests),
            Tab::new(Place::PullRequest(3)),
        ];
        let mut active = 0;
        open_in_tabs(
            &mut tabs,
            &mut active,
            Place::PullRequest(3),
            Opening::InFront,
        );
        assert_eq!((tabs.len(), active), (2, 1));
        let change = open_in_tabs(
            &mut tabs,
            &mut active,
            Place::PullRequest(9),
            Opening::InFront,
        );
        assert_eq!(change, ScreenChange::Changed);
        assert_eq!((tab_places(&tabs)[2], active), (Place::PullRequest(9), 2));
    }
}
