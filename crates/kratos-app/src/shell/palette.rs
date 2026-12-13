use gpui::{AppContext, Context, Focusable, Keystroke, SharedString, Window};
use gpui_base::input::InputEvent;

use super::{Overlay, ProjectFiles, Shell};
use crate::{
    keys,
    palette::{self, Command, Mark, Palette, Run},
    search,
    threads::Place,
    ui,
};

impl Shell {
    pub(super) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Palette(_)) {
            self.overlay = Overlay::None;
        }
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Team(_)) {
            return;
        }
        if matches!(self.overlay, Overlay::Palette(_)) {
            self.close_palette(window, cx);
            return;
        }
        let input = cx.new(|cx| {
            let state = ui::textarea((1, 1), "Search threads, files and actions", window, cx);
            state.focus(window, cx);
            state
        });
        cx.subscribe_in(&input, window, |shell, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && let Overlay::Palette(palette) = &mut shell.overlay
            {
                palette.select(0);
                cx.notify();
            }
        })
        .detach();
        self.overlay = Overlay::Palette(Palette::new(input));
        self.ensure_project_files(cx);
        cx.notify();
    }

    fn ensure_project_files(&mut self, cx: &mut Context<Self>) {
        let already_current = match &self.project_files {
            ProjectFiles::Loading(root) | ProjectFiles::Loaded { root, .. } => {
                *root == self.project
            }
            ProjectFiles::Unloaded => false,
        };
        if already_current {
            return;
        }
        let expected_root = self.project.clone();
        let walk_root = expected_root.clone();
        self.project_files = ProjectFiles::Loading(expected_root.clone());
        cx.spawn(async move |shell, cx| {
            let files = cx
                .background_executor()
                .spawn(async move {
                    search::walk(&walk_root)
                        .into_iter()
                        .map(SharedString::from)
                        .collect()
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    if shell.project == expected_root {
                        shell.project_files = ProjectFiles::Loaded {
                            root: expected_root,
                            files,
                        };
                        cx.notify();
                    }
                })
                .ok();
        })
        .detach();
    }

    fn palette_commands(&self) -> Vec<Command> {
        let mut commands: Vec<Command> = keys::palette_entries()
            .into_iter()
            .map(|entry| Command {
                mark: Mark::Icon(entry.icon),
                label: entry.label.into(),
                note: keys::label(entry.label).into(),
                run: entry.run,
            })
            .collect();
        commands.extend(self.threads.iter().map(|thread| Command {
            mark: Mark::Provider(thread.defaults.model.subscription),
            label: thread.title.clone(),
            note: thread.when.into(),
            run: Run::Thread(thread.id),
        }));
        if let ProjectFiles::Loaded { root, files } = &self.project_files
            && *root == self.project
        {
            commands.extend(files.iter().map(|path| {
                let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
                Command {
                    mark: Mark::File,
                    label: name.to_owned().into(),
                    note: folder.to_owned().into(),
                    run: Run::File(path.clone()),
                }
            }));
        }
        commands
    }

    pub(super) fn filtered_commands(&self, cx: &Context<Self>) -> Vec<Command> {
        let Overlay::Palette(palette) = &self.overlay else {
            return Vec::new();
        };
        let query = palette.input.read(cx).value().to_string();
        let mut commands = palette::filter(self.palette_commands(), &query);
        if query.trim().is_empty() {
            commands.retain(|command| !matches!(command.run, Run::File(_)));
        }
        commands
    }

    pub(super) fn intercept_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.handle_plan_shortcut(keystroke, window, cx) || keystroke.modifiers.modified() {
            return;
        }
        let key = keystroke.key.as_str();
        match (&self.overlay, key) {
            (Overlay::Palette(_), _) => {
                if !self.handle_palette_key(key, window, cx) {
                    return;
                }
            }
            (Overlay::Renaming(..), "escape") => self.finish_rename(false, window, cx),
            (Overlay::ThreadMenu(_), "escape") => self.overlay = Overlay::None,
            (Overlay::Team(_), "escape") => self.escape_team_dialog(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn handle_plan_shortcut(
        &mut self,
        keystroke: &Keystroke,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = keystroke.modifiers;
        let is_shift_tab = keystroke.key == "tab"
            && modifiers.shift
            && !(modifiers.control || modifiers.alt || modifiers.platform);
        let in_composer = !matches!(
            self.place(),
            Place::Settings | Place::PullRequests | Place::PullRequest(_)
        ) && self
            .active_input()
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if !(is_shift_tab && in_composer) {
            return false;
        }
        let current_plan = self
            .current()
            .map_or(self.defaults.plan, |thread| thread.defaults.plan);
        self.set_plan(!current_plan, cx);
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn handle_palette_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let commands = self.filtered_commands(cx);
        let Overlay::Palette(palette) = &mut self.overlay else {
            return false;
        };
        match key {
            "down" => {
                palette.select((palette.selected() + 1).min(commands.len().saturating_sub(1)));
            }
            "up" => palette.select(palette.selected().saturating_sub(1)),
            "enter" => {
                let selected = palette.selected();
                if let Some(command) = commands.get(selected) {
                    self.execute_command(command.run.clone(), window, cx);
                }
            }
            "escape" => self.close_palette(window, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn execute_command(
        &mut self,
        command: Run,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_palette(window, cx);
        if let Some(app_command) = keys::app_command(&command) {
            self.run_command(app_command, window, cx);
            return;
        }
        match command {
            Run::Thread(id) => self.navigate_to(Place::Thread(id), window, cx),
            Run::File(path) => self.open_file(path, cx),
            _ => {}
        }
        cx.notify();
    }
}
