use std::rc::Rc;

use gpui::{App, AppContext, Context, Entity, Focusable, IntoElement, SharedString, Window};
use gpui_base::input::InputEvent;

use super::{Overlay, Shell, TeamSelection};
use crate::{
    assets::Icon,
    pull_page::PullPage,
    pulls::PullRequest,
    pulls_page::{DraggedPull, Opening, PullsPage},
    saved::Look,
    sheet::View,
    sidebar::{
        self, Facts, OnSidebarAction, RowActivity, RowMode, RowSelection, Section, SidebarAction,
        SidebarProps, TeamSidebarAction, ThreadAction, ThreadRow,
    },
    threads::{Place, Tab, Thread, ThreadId},
    title_bar::{
        NavButton, OnDropPull, PullDrop, TabAction, TabIcon, TabItem, ThreadActivity,
        TitleBarProps, Toggle, WindowChrome,
    },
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
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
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
        match action {
            SidebarAction::Search => self.open_palette(window, cx),
            SidebarAction::Go(place) => self.navigate_to(place, window, cx),
            SidebarAction::ToggleSection(section) => self.fold_sidebar_section(section),
            SidebarAction::NewThreadInProject(folder) => {
                self.new_thread_in_project(folder, window, cx);
            }
            SidebarAction::Team(team) => self.handle_team_sidebar_action(team, window, cx),
            SidebarAction::Thread(thread) => self.handle_thread_action(thread, window, cx),
        }
        cx.notify();
    }

    fn handle_team_sidebar_action(
        &mut self,
        action: TeamSidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TeamSidebarAction::OpenDialog(target) => self.open_team(target, window, cx),
            TeamSidebarAction::Toggle(at) => {
                self.open_team = if self.open_team == TeamSelection::Open(at) {
                    TeamSelection::None
                } else {
                    TeamSelection::Open(at)
                };
            }
        }
    }

    fn handle_thread_action(
        &mut self,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ThreadAction::OpenMenu(id) => self.toggle_thread_menu(id),
            ThreadAction::CloseMenu => self.close_thread_menu(),
            ThreadAction::Pin(id) => self.toggle_pin(id, cx),
            ThreadAction::Rename(id) => self.start_rename(id, window, cx),
            ThreadAction::Delete(id) => self.delete_thread(id, window, cx),
            ThreadAction::Answer(id, answer) => self.answer_waiting(id, answer, cx),
        }
    }

    fn toggle_thread_menu(&mut self, id: ThreadId) {
        self.overlay = if matches!(self.overlay, Overlay::ThreadMenu(open) if open == id) {
            Overlay::None
        } else {
            Overlay::ThreadMenu(id)
        };
    }

    fn close_thread_menu(&mut self) {
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
    }

    fn fold_sidebar_section(&mut self, section: Section) {
        match self.folded_sections.iter().position(|s| *s == section) {
            Some(at) => drop(self.folded_sections.remove(at)),
            None => self.folded_sections.push(section),
        }
    }

    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            self.overlay = Overlay::None;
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
        self.overlay = Overlay::Renaming(id, input);
    }

    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.overlay, Overlay::Renaming(..)) {
            return;
        }
        let Overlay::Renaming(id, input) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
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
        if matches!(self.overlay, Overlay::ThreadMenu(_)) {
            self.overlay = Overlay::None;
        }
        if let Some(thread) = self.thread_mut(id) {
            thread.pinned ^= true;
        }
        self.remember_look(id, cx);
    }

    fn remember_look(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(id) else {
            return;
        };
        let Some(remote) = thread.remote() else {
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
        if matches!(
            self.overlay,
            Overlay::ThreadMenu(target) | Overlay::Renaming(target, _) if target == id
        ) {
            self.overlay = Overlay::None;
        }
        self.following.remove(&id);
        let remote = self.thread(id).and_then(|thread| thread.remote().cloned());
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
                TabIcon::Provider(self.defaults.model.subscription, ThreadActivity::Idle),
            ),
            Place::Settings => ("Settings".into(), TabIcon::Icon(Icon::SETTINGS)),
            Place::PullRequests => ("Pull requests".into(), TabIcon::Icon(Icon::PULL_REQUEST)),
            Place::PullRequest(number) => (
                self.pull_page(number, cx).map_or_else(
                    || format!("#{number}").into(),
                    |page| format!("#{number} {}", page.read(cx).pull().title).into(),
                ),
                TabIcon::Icon(Icon::PULL_REQUEST),
            ),
            Place::Thread(id) => self.thread(id).map_or_else(
                || {
                    (
                        "New thread".into(),
                        TabIcon::Provider(self.defaults.model.subscription, ThreadActivity::Idle),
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
            chrome: if window.is_fullscreen() {
                WindowChrome::Fullscreen
            } else {
                WindowChrome::Windowed
            },
            tab_scroll: self.tab_scroll.clone(),
            tabs,
            on_tab: Self::callback2(cx, Self::handle_tab_action),
            new_tab: Self::action(cx, Self::new_tab),
            back: if active_tab.can_go_back() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].back();
                    shell.sync_after_navigation(window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            forward: if active_tab.can_go_forward() {
                NavButton::Enabled(Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].forward();
                    shell.sync_after_navigation(window, cx);
                }))
            } else {
                NavButton::Disabled
            },
            sidebar: Toggle {
                active: self.sidebar_open(),
                action: Self::action(cx, |shell, _, cx| shell.toggle_sidebar(cx)),
            },
            session: self.current().is_some().then(|| Toggle {
                active: self.is_card_visible(),
                action: Self::action(cx, |shell, _, _| shell.toggle_card()),
            }),
            terminal: Toggle {
                active: self.panes.dock.is_terminal_open(),
                action: Self::action(cx, Self::toggle_terminal),
            },
            usage: self.usage.clone(),
            drop_pull: if cx.has_active_drag() {
                let shell = cx.weak_entity();
                let on_drop: OnDropPull = Rc::new(move |DraggedPull(pull), window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            shell.open_pull(pull.clone(), Opening::InFront, window, cx);
                        })
                        .ok();
                });
                PullDrop::Active(on_drop)
            } else {
                PullDrop::Disabled
            },
        }
    }

    pub(super) fn render_sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let active_id = self.current().map(|thread| thread.id);
        let rows = self
            .threads
            .iter()
            .map(|thread| {
                let activity = if let Some(question) = thread.question() {
                    RowActivity::Waiting(question)
                } else if thread.is_working() {
                    RowActivity::Working(
                        self.appearance
                            .agent_colors
                            .rgb(thread.defaults.model.maker),
                    )
                } else {
                    RowActivity::Idle
                };
                ThreadRow {
                    id: thread.id,
                    title: thread.title.clone(),
                    activity,
                    pinned: thread.pinned,
                    selected: if active_id == Some(thread.id) {
                        RowSelection::Active
                    } else {
                        RowSelection::Normal
                    },
                    folder: thread.workspace.folder().to_path_buf(),
                    facts: Facts {
                        project: thread.workspace.project_label(),
                        worktree: thread.workspace.worktree_label(),
                        model: format!(
                            "{} · {}",
                            thread.defaults.model.name,
                            thread.defaults.effort().name()
                        )
                        .into(),
                        mark: thread.defaults.model.maker.mark(),
                    },
                }
            })
            .collect();
        let mode = match &self.overlay {
            Overlay::ThreadMenu(id) => RowMode::Menu(*id),
            Overlay::Renaming(id, input) => RowMode::Renaming(*id, input),
            Overlay::None | Overlay::Palette(_) | Overlay::Team(_) => RowMode::Normal,
        };
        let on_action: OnSidebarAction = Self::callback(cx, Self::handle_sidebar_action);
        sidebar::sidebar(
            &SidebarProps {
                rows,
                mode,
                project_folder: self.project.clone(),
                scroll: &self.sidebar_scroll,
                engine: self.engine.link_status(),
                folded: &self.folded_sections,
                teams: &self.teams,
                open_team: self.open_team.index(),
            },
            &on_action,
        )
    }
}

fn thread_tab_icon(thread: &Thread) -> TabIcon {
    let activity = if thread.is_working() {
        ThreadActivity::Working
    } else if thread.needs_you() {
        ThreadActivity::NeedsYou
    } else {
        ThreadActivity::Idle
    };
    TabIcon::Provider(thread.defaults.model.subscription, activity)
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
