use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, point, px,
};

use crate::{
    assets::Icon,
    menu, theme,
    ui::{WindowAction, file_name},
};

const ROW_HEIGHT: f32 = 40.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuSection {
    Folder,
    Machine,
    Worktree,
}

pub(crate) struct Environment {
    pub(crate) folder: PathBuf,
    worktree: bool,
    pub(crate) in_session_card: bool,
    open_menu: Option<MenuSection>,
    choose_folder: WindowAction,
}

impl Environment {
    pub(crate) fn new(folder: PathBuf, choose_folder: WindowAction) -> Self {
        Self {
            folder,
            worktree: true,
            in_session_card: false,
            open_menu: None,
            choose_folder,
        }
    }

    fn worktree_label(use_worktree: bool) -> &'static str {
        if use_worktree {
            "New worktree"
        } else {
            "This checkout"
        }
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.open_menu = None;
        cx.notify();
    }

    fn menu_items(&self, section: MenuSection, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match section {
            MenuSection::Folder => vec![
                menu::heading("Project folder").into_any_element(),
                menu::choice(
                    "current-folder",
                    Some((Icon::FOLDER, theme::text_muted())),
                    file_name(&self.folder),
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .into_any_element(),
                menu::separator().into_any_element(),
                menu::item("choose-folder")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_menu(cx);
                        (this.choose_folder)(window, cx);
                    }))
                    .child(Icon::PLUS.render(14., theme::text_muted()))
                    .child("Choose another folder…")
                    .into_any_element(),
            ],
            MenuSection::Machine => vec![
                menu::heading("Runs on").into_any_element(),
                menu::choice(
                    "this-machine",
                    Some((Icon::MONITOR, theme::text_muted())),
                    "This machine",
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
            ],
            MenuSection::Worktree => [true, false]
                .into_iter()
                .map(|use_worktree| {
                    let label = Self::worktree_label(use_worktree);
                    let detail = if use_worktree {
                        "Works on its own copy of the branch, so your checkout stays as it is."
                    } else {
                        "Works in the folder as it is, beside your own changes."
                    };
                    menu::described(
                        label,
                        (Icon::BRANCH, theme::text_muted()),
                        label,
                        detail,
                        self.worktree == use_worktree,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.worktree = use_worktree;
                        this.close_menu(cx);
                    }))
                    .into_any_element()
                })
                .collect(),
        }
    }

    fn selector(
        &self,
        section: MenuSection,
        icon: Icon,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_open = self.open_menu == Some(section);
        let control: Stateful<Div> = div()
            .id(match section {
                MenuSection::Folder => "env-folder",
                MenuSection::Machine => "env-machine",
                MenuSection::Worktree => "env-worktree",
            })
            .h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(if self.in_session_card { 8. } else { 6. }))
            .rounded(px(if self.in_session_card { 7. } else { 8. }))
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
            .child(icon.render(13., theme::text_muted()))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(section == MenuSection::Machine, |control| {
                control.child(div().size(px(6.)).rounded_full().bg(theme::green()))
            })
            .when(!self.in_session_card, |control| {
                control.child(Icon::CHEVRON_DOWN.render(10., theme::text_muted()))
            });
        let (anchor, offset) = if self.in_session_card {
            (Anchor::TopLeft, point(px(0.), px(32.)))
        } else {
            (Anchor::BottomLeft, point(px(0.), px(-6.)))
        };
        div()
            .relative()
            .min_w_0()
            .when(self.in_session_card, Styled::w_full)
            .child(control.when(self.in_session_card, Styled::w_full))
            .when(is_open, |container| {
                container.child(div().absolute().top_0().left_0().child(menu::popover(
                    "environment-menu",
                    anchor,
                    offset,
                    260.,
                    cx.listener(|this, _, _, cx| this.close_menu(cx)),
                    self.menu_items(section, cx),
                )))
            })
    }
}

impl Render for Environment {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = self.selector(
            MenuSection::Folder,
            Icon::FOLDER,
            file_name(&self.folder),
            cx,
        );
        let machine = self.selector(
            MenuSection::Machine,
            Icon::MONITOR,
            "This machine".into(),
            cx,
        );
        let worktree = self.selector(
            MenuSection::Worktree,
            Icon::BRANCH,
            Self::worktree_label(self.worktree).into(),
            cx,
        );
        if self.in_session_card {
            return div()
                .flex()
                .flex_col()
                .text_color(theme::text_soft())
                .child(folder)
                .child(machine)
                .child(worktree);
        }
        div()
            .h(px(ROW_HEIGHT))
            .px(px(4.))
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(theme::text())
            .child(folder)
            .child(machine.flex_none())
            .child(div().flex_1())
            .child(worktree.flex_none())
    }
}
