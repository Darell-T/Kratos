use gpui::{AppContext as _, Context, Window};
use gpui_base::input::InputState;

use super::{Overlay, Shell, settings::PathPick};
use crate::{
    composer,
    team::{Team, TeamAction, TeamDialog, TeamTarget},
};

impl Shell {
    pub(super) fn open_team(
        &mut self,
        target: TeamTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = match target {
            TeamTarget::Existing(at) => self.teams.get(at).cloned().unwrap_or_default(),
            TeamTarget::New => Team::default(),
        };
        let name = draft.name.clone();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Team name");
            state.set_editor_style(composer::editor_style());
            state.set_value(name, window, cx);
            state.focus(window, cx);
            state
        });
        self.overlay = Overlay::Team(Box::new(TeamDialog {
            name: input,
            draft,
            target,
            menu: None,
        }));
        cx.notify();
    }

    pub(super) fn close_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Team(_)) {
            self.overlay = Overlay::None;
        }
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn escape_team_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Overlay::Team(dialog) = &mut self.overlay
            && dialog.menu.is_some()
        {
            dialog.menu = None;
            return;
        }
        self.close_team(window, cx);
    }

    pub(super) fn team_named(&self, cx: &Context<Self>) -> bool {
        matches!(
            &self.overlay,
            Overlay::Team(dialog) if !dialog.name.read(cx).value().trim().is_empty()
        )
    }

    pub(super) fn handle_team_action(
        &mut self,
        action: TeamAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TeamAction::Close => self.close_team(window, cx),
            TeamAction::Save => self.save_team(window, cx),
            TeamAction::ChoosePicture => self.choose_team_picture(cx),
            TeamAction::Edit(edit) => {
                if let Overlay::Team(dialog) = &mut self.overlay {
                    dialog.apply(edit);
                    cx.notify();
                }
            }
        }
    }

    fn save_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.team_named(cx) {
            return;
        }
        let Overlay::Team(dialog) = &self.overlay else {
            return;
        };
        let team = Team {
            name: dialog.name.read(cx).value().trim().to_owned().into(),
            ..dialog.draft.clone()
        };
        match dialog.target {
            TeamTarget::Existing(at) if at < self.teams.len() => self.teams[at] = team,
            TeamTarget::New | TeamTarget::Existing(_) => self.teams.push(team),
        }
        self.close_team(window, cx);
    }

    fn choose_team_picture(&mut self, cx: &mut Context<Self>) {
        self.pick_paths(
            "Choose a team picture",
            PathPick::File,
            cx,
            |shell, mut paths, cx| {
                if let Some(path) = paths.pop()
                    && let Overlay::Team(dialog) = &mut shell.overlay
                {
                    dialog.draft.picture = Some(path);
                    cx.notify();
                }
            },
        );
    }
}
