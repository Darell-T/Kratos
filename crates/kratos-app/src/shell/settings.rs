use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    App, AppContext, Context, Entity, PathPromptOptions, ScrollHandle, Window, WindowAppearance,
    WindowBackgroundAppearance,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::Shell;
use crate::{
    appearance, desktop,
    effort::{self, Colors, Slot},
    motion::Glide,
    provider::{AgentColors, Provider},
    saved::{self, Layout, Saved},
    settings_page::{Change, ThemeChange, WallpaperChange},
    theme,
    themes::{self, Theme, ThemeChoice},
    tree::FileTree,
    ui, wallpaper,
};

pub(super) struct AppearanceState {
    pub(super) effort_colors: Colors,
    pub(super) color_slot: Slot,
    pub(super) color_hex: Entity<TextareaState>,
    pub(super) agent_colors: AgentColors,
    pub(super) agent_hex: [Entity<TextareaState>; Provider::ALL.len()],
    pub(super) settings_scroll: Glide,
    pub(super) theme_list_scroll: ScrollHandle,
    pub(super) theme_menu_open: bool,
    pub(super) themes: Rc<Vec<Theme>>,
    pub(super) theme_choice: ThemeChoice,
    pub(super) system_appearance: theme::Appearance,
    pub(super) backdrop: Option<WindowBackgroundAppearance>,
}

impl AppearanceState {
    pub(super) fn new(saved: &Saved, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let color_hex = hex_input(
            "Hex, like 61AFEF",
            saved.colors.get(Slot::Level(0)),
            window,
            cx,
            |shell, color| {
                shell
                    .appearance
                    .effort_colors
                    .set(shell.appearance.color_slot, color);
            },
        );
        let agent_hex = Provider::ALL.map(|provider| {
            hex_input(
                "D97757",
                saved.agent_colors.get(provider),
                window,
                cx,
                move |shell, color| shell.appearance.agent_colors.set(provider, color),
            )
        });
        Self {
            effort_colors: saved.colors,
            color_slot: Slot::Level(0),
            color_hex,
            agent_colors: saved.agent_colors,
            agent_hex,
            settings_scroll: Glide::new(),
            theme_list_scroll: ScrollHandle::new(),
            theme_menu_open: false,
            themes: Rc::new(themes::all()),
            theme_choice: saved.theme.clone(),
            system_appearance: map_window_appearance(window.appearance()),
            backdrop: None,
        }
    }
}

fn hex_input(
    placeholder: &'static str,
    initial: u32,
    window: &mut Window,
    cx: &mut Context<Shell>,
    on_color: impl Fn(&mut Shell, u32) + 'static,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        let mut state = ui::textarea((1, 1), placeholder, window, cx);
        state.set_value(format!("{initial:06X}"), window, cx);
        state
    });
    cx.subscribe(&input, move |shell, input, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        if let Some(color) = effort::parse_hex(&input.read(cx).value()) {
            on_color(shell, color);
            cx.notify();
        }
    })
    .detach();
    input
}

impl Shell {
    pub(super) fn set_project(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.environment.update(cx, |environment, cx| {
            environment.set_folder(folder.clone(), cx)
        });
        self.sync_project_panes(folder, cx);
    }

    pub(super) fn sync_project_panes(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.tree = FileTree::new(folder.clone());
        self.panes.search.results = None;
        self.project_files = None;
        self.panes.view = None;
        self.panes
            .git
            .update(cx, |git, cx| git.set_folder(folder.clone(), cx));
        self.panes
            .terminal
            .update(cx, |terminal, _| terminal.set_folder(folder.clone()));
        self.pulls
            .update(cx, |pulls, _| pulls.set_folder(folder.clone()));
        self.project = folder;
        cx.notify();
    }

    pub(super) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open folder".into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(mut paths))) = chosen.await else {
                return;
            };
            let Some(folder) = paths.pop() else {
                return;
            };
            shell
                .update(cx, |shell, cx| shell.set_project(folder, cx))
                .ok();
        })
        .detach();
    }

    fn choose_wallpaper(&mut self, cx: &mut Context<Self>) {
        let folder = self
            .settings_path
            .as_deref()
            .and_then(Path::parent)
            .map(|home| home.join("wallpaper"));
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose picture".into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(mut paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.pop() else {
                return;
            };
            let loaded = cx.background_executor().spawn(async move {
                let image = wallpaper::load(&path)?;
                let kept = folder
                    .and_then(|folder| {
                        wallpaper::keep(&path, &folder)
                            .inspect_err(|error| {
                                eprintln!(
                                    "kratos: wallpaper not copied to {}: {error}",
                                    folder.display()
                                )
                            })
                            .ok()
                    })
                    .unwrap_or(path);
                image::ImageResult::Ok((image, kept))
            });
            let Ok((image, path)) = loaded.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    shell.wallpaper.set_image(image, path);
                    shell.save_now(cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn handle_settings_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Change::Model(model) => {
                self.model = model;
                self.effort = self.effort.within(model);
            }
            Change::Effort(effort) => self.effort = effort,
            Change::Access(access) => self.access = access,
            Change::Plan(enabled) => self.plan = enabled,
            Change::Wallpaper(change) => self.handle_wallpaper_change(change, cx),
            Change::Shell(index) => self
                .panes
                .terminal
                .update(cx, |terminal, _| terminal.set_default(index)),
            Change::Palette(index) => {
                self.appearance.effort_colors = effort::PRESETS[index].colors;
                self.sync_slot_hex(window, cx);
            }
            Change::ColorSlot(slot) => {
                self.appearance.color_slot = slot;
                self.sync_slot_hex(window, cx);
            }
            Change::Theme(change) => self.handle_theme_change(change, cx),
            Change::AgentColor(provider, color) => {
                self.appearance.agent_colors.set(provider, color);
                self.appearance.agent_hex[provider as usize].update(cx, |state, cx| {
                    state.set_value(format!("{color:06X}"), window, cx);
                });
            }
        }
        cx.notify();
    }

    fn handle_wallpaper_change(&mut self, change: WallpaperChange, cx: &mut Context<Self>) {
        match change {
            WallpaperChange::Choose => self.choose_wallpaper(cx),
            WallpaperChange::Settings(settings) => self.wallpaper.settings = settings,
            WallpaperChange::Remove => {
                self.wallpaper.clear();
                self.save_now(cx);
            }
        }
    }

    fn handle_theme_change(&mut self, change: ThemeChange, cx: &mut Context<Self>) {
        match change {
            ThemeChange::Menu(open) => {
                self.appearance.theme_menu_open = open;
                if open {
                    let showing = self
                        .appearance
                        .theme_choice
                        .appearance(self.appearance.system_appearance);
                    self.appearance
                        .theme_list_scroll
                        .scroll_to_item(appearance::chosen_line(
                            &self.appearance.themes,
                            &self.appearance.theme_choice,
                            showing,
                        ));
                }
            }
            ThemeChange::Mode(mode) => {
                self.appearance.theme_choice.mode = mode;
                self.apply_theme(cx);
            }
            ThemeChange::Glass(glass) => {
                self.appearance.theme_choice.glass = glass;
                self.apply_theme(cx);
            }
            ThemeChange::Theme(index) => {
                self.appearance.theme_menu_open = false;
                self.appearance
                    .theme_choice
                    .choose(&self.appearance.themes[index]);
                self.apply_theme(cx);
            }
        }
    }

    fn sync_slot_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hex = format!(
            "{:06X}",
            self.appearance
                .effort_colors
                .get(self.appearance.color_slot)
        );
        self.appearance
            .color_hex
            .update(cx, |state, cx| state.set_value(hex, window, cx));
    }

    fn to_saved_settings(&self, cx: &App) -> Saved {
        let terminal = self.panes.terminal.read(cx);
        Saved {
            model: self.model,
            effort: self.effort,
            access: self.access,
            plan: self.plan,
            colors: self.appearance.effort_colors,
            agent_colors: self.appearance.agent_colors,
            favorites: self.picker.read(cx).favorites.clone(),
            wallpaper: self.wallpaper.path().map(Path::to_path_buf),
            wallpaper_settings: self.wallpaper.settings,
            shell: terminal
                .shell_names()
                .get(terminal.default_shell())
                .map(|name| (*name).to_owned()),
            theme: self.appearance.theme_choice.clone(),
            window: self.window_place,
            looks: self.looks.clone(),
            layout: Layout {
                sidebar_open: self.sidebar_open,
                card_width: self.panes.card_width,
                column_width: self.panes.column_width,
                terminal_width: self.panes.terminal_width,
                terminal_height: self.panes.terminal_height,
            },
        }
    }

    pub(super) fn read_desktop_shade(cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            let shade = cx.background_spawn(async { desktop::shade() }).await;
            shell
                .update(cx, |shell, cx| {
                    theme::set_desktop(shade);
                    shell.apply_theme(cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn save_now(&mut self, cx: &mut Context<Self>) {
        let pending = self.save_task.take().is_some();
        let snapshot = self.to_saved_settings(cx);
        let Some(path) = self
            .settings_path
            .clone()
            .filter(|_| pending || snapshot != self.saved)
        else {
            return;
        };
        self.saved = snapshot.clone();
        if let Err(error) = saved::store(&path, &snapshot) {
            eprintln!("kratos: settings not saved to {}: {error}", path.display());
        }
    }

    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
        let snapshot = self.to_saved_settings(cx);
        let Some(path) = self
            .settings_path
            .clone()
            .filter(|_| snapshot != self.saved)
        else {
            return;
        };
        self.saved = snapshot.clone();
        let timer = cx.background_executor().timer(SAVE_DEBOUNCE);
        self.save_task = Some(cx.background_spawn(async move {
            timer.await;
            if let Err(error) = saved::store(&path, &snapshot) {
                eprintln!("kratos: settings not saved to {}: {error}", path.display());
            }
        }));
    }
}

pub(super) fn map_window_appearance(appearance: WindowAppearance) -> theme::Appearance {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => theme::Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => theme::Appearance::Dark,
    }
}
