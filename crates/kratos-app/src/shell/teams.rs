use gpui::{AppContext as _, Context, PathPromptOptions, Window};

use gpui_base::input::InputState;

use super::Shell;
use crate::{
    composer,
    team::{Team, TeamAction, TeamDialog},
};

impl Shell {
    pub(super) fn open_team(
        &mut self,
        editing: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = editing
            .and_then(|at| self.teams.get(at).cloned())
            .unwrap_or_default();
        let name = draft.name.clone();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("Team name");
            state.set_editor_style(composer::editor_style());
            state.set_value(name, window, cx);
            state.focus(window, cx);
            state
        });
        self.team_dialog = Some(TeamDialog {
            name: input,
            draft,
            editing,
            menu: None,
        });
        cx.notify();
    }

    pub(super) fn close_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.team_dialog = None;
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn team_named(&self, cx: &Context<Self>) -> bool {
        self.team_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.name.read(cx).value().trim().is_empty())
    }

    pub(super) fn handle_team_action(
        &mut self,
        action: TeamAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TeamAction::Close => return self.close_team(window, cx),
            TeamAction::Save => return self.save_team(window, cx),
            TeamAction::ChoosePicture => return self.choose_team_picture(cx),
            _ => {}
        }
        let Some(dialog) = self.team_dialog.as_mut() else {
            return;
        };
        let team = &mut dialog.draft;
        match action {
            TeamAction::ClearPicture => team.picture = None,
            TeamAction::AddOrchestrator => team.add_orchestrator(),
            TeamAction::RemoveOrchestrator => team.orchestrator = None,
            TeamAction::OpenMenu(seat) => dialog.menu = Some(seat),
            TeamAction::CloseMenu => dialog.menu = None,
            TeamAction::Pick(seat, model) => {
                team.set_model(seat, model);
                dialog.menu = None;
            }
            TeamAction::Close | TeamAction::Save | TeamAction::ChoosePicture => {}
        }
        cx.notify();
    }

    fn save_team(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.team_named(cx) {
            return;
        }
        let Some(dialog) = self.team_dialog.as_ref() else {
            return;
        };
        let team = Team {
            name: dialog.name.read(cx).value().trim().to_owned().into(),
            ..dialog.draft.clone()
        };
        match dialog.editing.filter(|&at| at < self.teams.len()) {
            Some(at) => self.teams[at] = team,
            None => self.teams.push(team),
        }
        self.close_team(window, cx);
    }

    fn choose_team_picture(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a team picture".into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(mut paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    if let Some(dialog) = shell.team_dialog.as_mut() {
                        dialog.draft.picture = Some(path);
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }
}
