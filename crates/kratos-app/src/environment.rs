use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, Context, Div, EventEmitter, InteractiveElement,
    IntoElement, ParentElement, Render, Rgba, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, point, px,
};

use crate::{
    assets::Icon,
    git::{self, RepoState},
    menu,
    motion::Presence,
    theme,
    threads::{ProjectPlace, WorkspaceTarget},
    ui::{WindowAction, file_name},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuSection {
    Machine,
    Folder,
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeChoice {
    NewWorktree,
    LocalCheckout,
    Existing { path: PathBuf, label: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvironmentEvent {
    FolderChanged(PathBuf),
}

impl EventEmitter<EnvironmentEvent> for Environment {}

pub(crate) fn machine_name() -> SharedString {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .map(SharedString::from)
        .unwrap_or_else(|| "This machine".into())
}

pub(crate) struct Environment {
    pub(crate) folder: PathBuf,
    pub(crate) choice: WorktreeChoice,
    repo: RepoState,
    repo_generation: u64,
    known_projects: Vec<PathBuf>,
    worktree_on: Presence,
    open_menu: Option<MenuSection>,
    choose_folder: WindowAction,
}

impl Environment {
    pub(crate) fn new(
        folder: PathBuf,
        choose_folder: WindowAction,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut known_projects = Vec::new();
        if !folder.as_os_str().is_empty() {
            known_projects.push(folder.clone());
        }
        let mut this = Self {
            folder: folder.clone(),
            choice: WorktreeChoice::NewWorktree,
            repo: RepoState::NoRepo,
            repo_generation: 0,
            known_projects,
            worktree_on: Presence::new(false),
            open_menu: None,
            choose_folder,
        };
        if !folder.as_os_str().is_empty() {
            this.refresh_repo(folder, cx);
        }
        this
    }

    pub(crate) fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if !folder.as_os_str().is_empty() && !self.known_projects.contains(&folder) {
            self.known_projects.push(folder.clone());
        }
        if matches!(self.choice, WorktreeChoice::Existing { .. }) {
            self.choice = WorktreeChoice::NewWorktree;
        }
        self.folder = folder.clone();
        if folder.as_os_str().is_empty() {
            self.repo_generation += 1;
            self.repo = RepoState::NoRepo;
            self.sync_worktree_presence();
            cx.notify();
        } else {
            self.refresh_repo(folder, cx);
        }
    }

    pub(crate) fn remember_projects(&mut self, folders: impl IntoIterator<Item = PathBuf>) {
        for folder in folders {
            if !folder.as_os_str().is_empty() && !self.known_projects.contains(&folder) {
                self.known_projects.push(folder);
            }
        }
    }

    pub(crate) fn workspace_target(&self) -> WorkspaceTarget {
        if self.folder.as_os_str().is_empty() {
            return WorkspaceTarget::NoProject;
        }
        let place = if matches!(self.repo, RepoState::Git { .. }) {
            match &self.choice {
                WorktreeChoice::NewWorktree => ProjectPlace::NewWorktree,
                WorktreeChoice::LocalCheckout => ProjectPlace::LocalCheckout,
                WorktreeChoice::Existing { path, label } => ProjectPlace::ExistingWorktree {
                    path: path.clone(),
                    label: label.clone().into(),
                },
            }
        } else {
            ProjectPlace::LocalCheckout
        };
        WorkspaceTarget::Project {
            name: file_name(&self.folder),
            folder: self.folder.clone(),
            place,
        }
    }

    fn refresh_repo(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.repo_generation += 1;
        let generation = self.repo_generation;
        cx.spawn(async move |this, cx| {
            let repo = cx
                .background_spawn(async move { git::worktrees(&folder) })
                .await;
            this.update(cx, |this, cx| {
                if this.repo_generation == generation {
                    this.repo = repo;
                    this.sync_worktree_presence();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn sync_worktree_presence(&mut self) {
        let active = matches!(self.repo, RepoState::Git { .. })
            && matches!(
                self.choice,
                WorktreeChoice::NewWorktree | WorktreeChoice::Existing { .. }
            );
        self.worktree_on.set_visible(active);
    }

    fn pick_worktree(&mut self, choice: WorktreeChoice, cx: &mut Context<Self>) {
        self.choice = choice;
        self.open_menu = None;
        self.sync_worktree_presence();
        cx.notify();
    }

    fn pick_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.open_menu = None;
        self.set_folder(folder.clone(), cx);
        cx.emit(EnvironmentEvent::FolderChanged(folder));
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.open_menu = None;
        cx.notify();
    }

    fn menu_items(&self, section: MenuSection, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match section {
            MenuSection::Machine => self.machine_menu(cx),
            MenuSection::Folder => self.folder_menu(cx),
            MenuSection::Worktree => self.worktree_menu(cx),
        }
    }

    fn machine_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            menu::heading("Runs on").into_any_element(),
            menu::choice(
                "this-machine",
                Some((Icon::MONITOR, theme::text_muted())),
                machine_name(),
                true,
            )
            .on_click(cx.listener(|this, _, _, cx| this.close_menu(cx)))
            .into_any_element(),
            div()
                .px(px(9.))
                .py(px(6.))
                .text_size(px(11.5))
                .line_height(px(15.))
                .text_color(theme::text_faint())
                .child("Your other computers will show here once they connect over Tailscale.")
                .into_any_element(),
        ]
    }

    fn folder_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = vec![menu::heading("Project folder").into_any_element()];
        let no_project = self.folder.as_os_str().is_empty();
        items.push(
            menu::choice(
                "no-project",
                Some((Icon::FOLDER, theme::text_faint())),
                "No project",
                no_project,
            )
            .debug_selector(|| "env-no-project".to_owned())
            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(PathBuf::new(), cx)))
            .into_any_element(),
        );
        if !self.known_projects.is_empty() {
            let mut project_items = Vec::with_capacity(self.known_projects.len());
            for (index, folder) in self.known_projects.iter().enumerate() {
                let chosen = *folder == self.folder;
                let picked = folder.clone();
                project_items.push(
                    menu::choice(
                        ("known-project", index),
                        Some((Icon::FOLDER, theme::text_muted())),
                        file_name(folder),
                        chosen,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_folder(picked.clone(), cx);
                    }))
                    .into_any_element(),
                );
            }
            items.push(
                div()
                    .id("project-list")
                    .occlude()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(project_items)
                    .into_any_element(),
            );
        }
        items.push(menu::separator().into_any_element());
        items.push(
            menu::item("choose-folder")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_menu(cx);
                    (this.choose_folder)(window, cx);
                }))
                .child(Icon::PLUS.render(14., theme::text_muted()))
                .child("Choose folder…")
                .into_any_element(),
        );
        items
    }

    fn worktree_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let RepoState::Git { branch, worktrees } = &self.repo else {
            let note = if self.folder.as_os_str().is_empty() {
                "Choose a project folder to use git worktrees."
            } else {
                "This folder is not a git repository yet."
            };
            return vec![
                menu::heading("Worktree").into_any_element(),
                menu::choice(
                    "local-only",
                    Some((Icon::BRANCH, theme::text_faint())),
                    "Local checkout",
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .into_any_element(),
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .text_color(theme::text_faint())
                    .child(note)
                    .into_any_element(),
            ];
        };
        let mut items = vec![
            menu::heading("Worktree").into_any_element(),
            menu::choice(
                "new-worktree",
                Some((Icon::BRANCH, theme::text_muted())),
                "New worktree",
                self.choice == WorktreeChoice::NewWorktree,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pick_worktree(WorktreeChoice::NewWorktree, cx);
            }))
            .into_any_element(),
            menu::choice(
                "local-checkout",
                Some((Icon::FOLDER, theme::text_muted())),
                format!("Local checkout ({branch})"),
                self.choice == WorktreeChoice::LocalCheckout,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.pick_worktree(WorktreeChoice::LocalCheckout, cx);
            }))
            .into_any_element(),
        ];
        let linked: Vec<_> = worktrees.iter().filter(|entry| !entry.is_main).collect();
        if !linked.is_empty() {
            items.push(menu::separator().into_any_element());
            items.push(menu::heading("Available worktrees").into_any_element());
            let mut list_items = Vec::with_capacity(linked.len());
            for (index, entry) in linked.into_iter().enumerate() {
                let selected = matches!(
                    &self.choice,
                    WorktreeChoice::Existing { path, .. } if *path == entry.path
                );
                let target = WorktreeChoice::Existing {
                    path: entry.path.clone(),
                    label: entry.label.clone(),
                };
                list_items.push(
                    menu::choice(
                        ("worktree-entry", index),
                        Some((Icon::BRANCH, theme::text_muted())),
                        entry.label.clone(),
                        selected,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_worktree(target.clone(), cx);
                    }))
                    .into_any_element(),
                );
            }
            items.push(
                div()
                    .id("worktree-list")
                    .occlude()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(list_items)
                    .into_any_element(),
            );
        }
        items
    }

    fn worktree_selector_label(&self) -> SharedString {
        match &self.repo {
            RepoState::NoRepo if self.folder.as_os_str().is_empty() => "No repo".into(),
            RepoState::NoRepo => "Local checkout".into(),
            RepoState::Git { branch, .. } => match &self.choice {
                WorktreeChoice::NewWorktree => "New worktree".into(),
                WorktreeChoice::LocalCheckout => branch.clone().into(),
                WorktreeChoice::Existing { label, .. } => label.clone().into(),
            },
        }
    }

    fn selector(
        &self,
        section: MenuSection,
        icon: Icon,
        icon_color: Rgba,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_open = self.open_menu == Some(section);
        let id = match section {
            MenuSection::Machine => "env-machine",
            MenuSection::Folder => "env-folder",
            MenuSection::Worktree => "env-worktree",
        };
        let control: Stateful<Div> = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .h(px(26.))
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(is_open, |control| control.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_menu = if this.open_menu == Some(section) {
                    None
                } else {
                    Some(section)
                };
                cx.notify();
            }))
            .child(icon.render(12., icon_color))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(section == MenuSection::Machine, |control| {
                control.child(div().size(px(6.)).rounded_full().bg(theme::green()))
            })
            .child(Icon::CHEVRON_DOWN.render(10., theme::text_muted()));
        div()
            .relative()
            .min_w_0()
            .child(control)
            .when(is_open, |container| {
                container.child(div().absolute().top_0().left_0().child(menu::popover(
                    "environment-menu",
                    Anchor::BottomLeft,
                    point(px(0.), px(-6.)),
                    260.,
                    cx.listener(|this, _, _, cx| this.close_menu(cx)),
                    self.menu_items(section, cx),
                )))
            })
    }
}

impl Render for Environment {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let machine = self.selector(
            MenuSection::Machine,
            Icon::MONITOR,
            theme::text_muted(),
            machine_name(),
            cx,
        );
        let folder_label = if self.folder.as_os_str().is_empty() {
            "No project".into()
        } else {
            file_name(&self.folder)
        };
        let folder_tint = if self.folder.as_os_str().is_empty() {
            theme::text_faint()
        } else {
            theme::text_muted()
        };
        let folder = self.selector(
            MenuSection::Folder,
            Icon::FOLDER,
            folder_tint,
            folder_label,
            cx,
        );
        let lit = self.worktree_on.progress(window);
        let branch_tint = theme::blend(theme::text_faint(), theme::text(), lit);
        let worktree = self.selector(
            MenuSection::Worktree,
            Icon::BRANCH,
            branch_tint,
            self.worktree_selector_label(),
            cx,
        );
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(machine.flex_none())
            .child(folder)
            .child(worktree.flex_none())
    }
}
