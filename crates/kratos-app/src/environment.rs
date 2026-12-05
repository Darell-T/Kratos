//! Where a thread runs: its folder, the machine, and whether it works in its own worktree. Shown in the tray under the
//! new-thread composer and in the session card, each with a menu to change it.

use std::{path::PathBuf, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, Context, Div, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, point, px, rgba,
};

use crate::{assets::Icon, menu, theme};

const TRAY_RADIUS: f32 = 14.;
const TRAY_HEIGHT: f32 = 40.;

/// The setting whose menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Setting {
    Folder,
    Machine,
    Worktree,
}

/// What choosing another folder does: the shell asks the system for one.
pub(crate) type ChooseFolder = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct Environment {
    pub(crate) folder: PathBuf,
    /// Whether a new thread gets its own worktree, or works in the folder as it is.
    pub(crate) worktree: bool,
    /// Whether it shows in the session card, as rows, rather than in the tray.
    pub(crate) in_card: bool,
    open: Option<Setting>,
    choose_folder: ChooseFolder,
}

impl Environment {
    pub(crate) fn new(folder: PathBuf, choose_folder: ChooseFolder) -> Self {
        Self {
            folder,
            worktree: true,
            in_card: false,
            open: None,
            choose_folder,
        }
    }

    fn folder_name(&self) -> SharedString {
        self.folder
            .file_name()
            .map_or_else(
                || self.folder.to_string_lossy(),
                |name| name.to_string_lossy(),
            )
            .into_owned()
            .into()
    }

    fn worktree_name(&self) -> &'static str {
        if self.worktree {
            "New worktree"
        } else {
            "This checkout"
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    fn menu(&self, setting: Setting, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match setting {
            Setting::Folder => vec![
                menu::heading("Project folder").into_any_element(),
                menu::choice(
                    "current-folder",
                    Some((Icon::FOLDER, theme::text_muted())),
                    self.folder_name(),
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .into_any_element(),
                menu::separator().into_any_element(),
                menu::item("choose-folder")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(cx);
                        (this.choose_folder)(window, cx);
                    }))
                    .child(Icon::PLUS.render(14., theme::text_muted()))
                    .child("Choose another folder…")
                    .into_any_element(),
            ],
            Setting::Machine => vec![
                menu::heading("Runs on").into_any_element(),
                menu::choice(
                    "this-machine",
                    Some((Icon::MONITOR, theme::text_muted())),
                    "This machine",
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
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
            Setting::Worktree => [true, false]
                .into_iter()
                .map(|worktree| {
                    let (name, detail) = if worktree {
                        (
                            "New worktree",
                            "Works on its own copy of the branch, so your checkout stays as it is.",
                        )
                    } else {
                        (
                            "This checkout",
                            "Works in the folder as it is, beside your own changes.",
                        )
                    };
                    menu::described(
                        name,
                        (Icon::BRANCH, theme::text_muted()),
                        name,
                        detail,
                        self.worktree == worktree,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.worktree = worktree;
                        this.close(cx);
                    }))
                    .into_any_element()
                })
                .collect(),
        }
    }

    /// One setting: an icon and its value, which opens its menu when clicked.
    fn setting(
        &self,
        setting: Setting,
        (icon, label): (Icon, SharedString),
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.open == Some(setting);
        let control: Stateful<Div> = div()
            .id(match setting {
                Setting::Folder => "env-folder",
                Setting::Machine => "env-machine",
                Setting::Worktree => "env-worktree",
            })
            .h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(if self.in_card { 8. } else { 6. }))
            .rounded(px(if self.in_card { 7. } else { 8. }))
            .cursor_pointer()
            .when(open, |control| control.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open = if this.open == Some(setting) {
                    None
                } else {
                    Some(setting)
                };
                cx.notify();
            }))
            .child(icon.render(13., theme::text_muted()))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(setting == Setting::Machine, |control| {
                control.child(div().size(px(6.)).rounded_full().bg(theme::green()))
            });
        // In the tray the menus open upward, over the composer; in the card they hang down.
        let (anchor, offset) = if self.in_card {
            (Anchor::TopLeft, point(px(0.), px(32.)))
        } else {
            (Anchor::BottomLeft, point(px(0.), px(-6.)))
        };
        div()
            .relative()
            .min_w_0()
            .when(self.in_card, |wrap| wrap.w_full())
            .child(control.when(self.in_card, |control| control.w_full()))
            .when(open, |wrap| {
                wrap.child(div().absolute().top_0().left_0().child(menu::popover(
                    "environment-menu",
                    anchor,
                    offset,
                    260.,
                    cx.listener(|this, _, _, cx| this.close(cx)),
                    self.menu(setting, cx),
                )))
            })
    }
}

impl Render for Environment {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = self.setting(Setting::Folder, (Icon::FOLDER, self.folder_name()), cx);
        let machine = self.setting(Setting::Machine, (Icon::MONITOR, "This machine".into()), cx);
        let worktree = self.setting(
            Setting::Worktree,
            (Icon::BRANCH, self.worktree_name().into()),
            cx,
        );
        if self.in_card {
            return div()
                .flex()
                .flex_col()
                .text_color(theme::text_soft())
                .child(folder)
                .child(machine)
                .child(worktree);
        }
        // The tray's top part, as tall as its corner rounding, sits behind the composer's surface.
        div()
            .h(px(TRAY_HEIGHT + TRAY_RADIUS))
            .pt(px(TRAY_RADIUS))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(TRAY_RADIUS))
            .border_1()
            .border_color(rgba(0xFFFFFF1A))
            .bg(rgba(0x0E0E0DB8))
            .text_size(px(12.))
            .text_color(rgba(0xB5AFA1FF))
            // In a narrow tray the folder's name is cut short, so the machine and worktree stay whole.
            .child(folder)
            .child(machine.flex_none())
            .child(worktree.flex_none())
    }
}
