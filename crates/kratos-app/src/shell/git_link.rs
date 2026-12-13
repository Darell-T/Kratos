use gpui::Context;

use super::Shell;
use crate::{
    git_tab::GitEvent,
    sheet::{Side, View},
};

impl Shell {
    pub(super) fn show_change(&mut self, event: &GitEvent, cx: &mut Context<Self>) {
        let showing_path = |shell: &Self, path: &str| matches!(&shell.panes.view, Some(View::Diff { diff, .. }) if diff.path == path);
        match event {
            GitEvent::Open { diff, undoable } => {
                let target = self.project.join(diff.path.as_ref());
                let view = View::diff(diff.clone(), *undoable);
                let line = view.line();
                self.panes
                    .open_in
                    .update(cx, |open_in, _| open_in.aim(target, line));
                self.panes.view = Some(view);
                self.panes.sheet_scroll.jump_to(0.);
            }
            GitEvent::Changed { diff, undoable } if showing_path(self, &diff.path) => {
                self.panes.view = Some(View::diff(diff.clone(), *undoable));
            }
            GitEvent::Gone(path) if showing_path(self, path) => self.panes.view = None,
            GitEvent::Changed { .. } | GitEvent::Gone(_) => {}
        }
        cx.notify();
    }

    pub(super) fn show_changes(&mut self) {
        self.panes.dock.open_sheet();
        self.panes.side = Side::Changes;
    }

    pub(super) fn watch_git(&mut self, cx: &mut Context<Self>) {
        let active = self.panes.dock.is_sheet_open() && self.panes.side == Side::Changes;
        self.panes.git.update(cx, |git, cx| git.watch(active, cx));
    }
}
