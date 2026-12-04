//! The code sheet's Changes tab and the shell: the diff the tab opens shows in the sheet and follows the file on disk,
//! and git is read only while the tab is in view.

use std::rc::Rc;

use gpui::{Context, point, px};

use super::Shell;
use crate::{
    diff::UndoHunk,
    git_tab::GitEvent,
    sheet::{PickSide, Side, View},
};

impl Shell {
    pub(super) fn show_change(&mut self, event: &GitEvent, cx: &mut Context<Self>) {
        let showing = |shell: &Self, path: &str| matches!(&shell.view, Some(View::Diff { diff, .. }) if diff.path == path);
        match event {
            GitEvent::Open { diff, undoable } => {
                let target = self.project.join(diff.path.as_ref());
                let view = View::diff(diff.clone(), *undoable);
                let line = view.line();
                self.open_in
                    .update(cx, |open_in, _| open_in.aim(target, line));
                self.view = Some(view);
                self.sheet_scroll.set_offset(point(px(0.), px(0.)));
            }
            GitEvent::Changed { diff, undoable } if showing(self, &diff.path) => {
                self.view = Some(View::diff(diff.clone(), *undoable));
            }
            GitEvent::Gone(path) if showing(self, path) => self.view = None,
            GitEvent::Changed { .. } | GitEvent::Gone(_) => {}
        }
        cx.notify();
    }

    pub(super) fn show_changes(&mut self) {
        self.sheet_open = true;
        self.side = Side::Changes;
    }

    pub(super) fn watch_git(&mut self, cx: &mut Context<Self>) {
        let wanted = self.sheet_open && self.side == Side::Changes;
        self.git.update(cx, |git, cx| git.watch(wanted, cx));
    }

    pub(super) fn side_action(cx: &Context<Self>) -> PickSide {
        let shell = cx.weak_entity();
        Rc::new(move |side, _, cx| {
            shell
                .update(cx, |shell, cx| {
                    shell.side = side;
                    cx.notify();
                })
                .ok();
        })
    }

    /// Puts back a hunk of the diff the sheet shows.
    pub(super) fn undo_action(cx: &Context<Self>) -> UndoHunk {
        let shell = cx.weak_entity();
        Rc::new(move |hunk, _, cx| {
            shell
                .update(cx, |shell, cx| {
                    if let Some(View::Diff { diff, .. }) = &shell.view {
                        let diff = diff.clone();
                        shell.git.update(cx, |git, cx| git.undo(diff, hunk, cx));
                    }
                })
                .ok();
        })
    }
}
