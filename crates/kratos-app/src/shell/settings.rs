use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    App, AppContext, Context, Entity, PathPromptOptions, ScrollHandle, Window, WindowAppearance,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::{ProjectFiles, Shell, panes::SearchState};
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

#[derive(Clone, Copy)]
pub(super) enum PathPick {
    Files,
    File,
    Directory,
}

#[derive(Default)]
pub(super) enum SaveState {
    #[default]
    Clean,
    Dirty,
    Scheduled {
        _task: gpui::Task<()>,
    },
}

pub(super) struct Persistence {
    pub(super) path: PathBuf,
    generation: u64,
    state: SaveState,
}

impl Persistence {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            generation: 0,
            state: SaveState::Clean,
        }
    }
}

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
            shell.schedule_save(cx);
            cx.notify();
        }
    })
    .detach();
    input
}

impl Shell {
    pub(super) fn pick_paths(
        &self,
        prompt: &'static str,
        kind: PathPick,
        cx: &mut Context<Self>,
        on_pick: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        let (files, directories, multiple) = match kind {
            PathPick::Files => (true, false, true),
            PathPick::File => (true, false, false),
            PathPick::Directory => (false, true, false),
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            shell.update(cx, |shell, cx| on_pick(shell, paths, cx)).ok();
        })
        .detach();
    }

    pub(super) fn set_project(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.environment.update(cx, |environment, cx| {
            environment.set_folder(folder.clone(), cx)
        });
        self.sync_project_panes(folder, cx);
    }

    pub(super) fn sync_project_panes(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.tree = FileTree::new(folder.clone());
        self.panes.search.state = SearchState::Idle;
        self.project_files = ProjectFiles::Unloaded;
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
        self.pick_paths(
            "Open folder",
            PathPick::Directory,
            cx,
            |shell, mut paths, cx| {
                if let Some(folder) = paths.pop() {
                    shell.set_project(folder, cx);
                }
            },
        );
    }

    fn choose_wallpaper(&mut self, cx: &mut Context<Self>) {
        let folder = self
            .persistence
            .as_ref()
            .and_then(|persistence| persistence.path.parent())
            .map(|home| home.join("wallpaper"));
        self.pick_paths(
            "Choose picture",
            PathPick::File,
            cx,
            move |_, mut paths, cx| {
                let Some(path) = paths.pop() else {
                    return;
                };
                cx.spawn(async move |shell, cx| {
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
                            shell.save_immediately(cx);
                            cx.notify();
                        })
                        .ok();
                })
                .detach();
            },
        );
    }

    pub(super) fn handle_settings_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_default_change(change, cx) {
            self.apply_appearance_change(change, window, cx);
        }
        cx.notify();
    }

    fn apply_default_change(&mut self, change: Change, cx: &mut Context<Self>) -> bool {
        match change {
            Change::Model(model) => self.defaults.set_model(model),
            Change::Effort(effort) => self.defaults.set_effort(effort),
            Change::Access(access) => self.defaults.access = access,
            Change::Plan(enabled) => self.defaults.plan = enabled,
            Change::Shell(index) => self
                .panes
                .terminal
                .update(cx, |terminal, _| terminal.set_default(index)),
            Change::Wallpaper(wallpaper) => {
                self.handle_wallpaper_change(wallpaper, cx);
                return true;
            }
            Change::Palette(_)
            | Change::ColorSlot(_)
            | Change::Theme(_)
            | Change::AgentColor(..) => {
                return false;
            }
        }
        self.schedule_save(cx);
        true
    }

    fn apply_appearance_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match change {
            Change::Palette(index) => {
                self.appearance.effort_colors = effort::PRESETS[index].colors;
                self.sync_slot_hex(window, cx);
                self.schedule_save(cx);
            }
            Change::ColorSlot(slot) => {
                self.appearance.color_slot = slot;
                self.sync_slot_hex(window, cx);
            }
            Change::Theme(change) => self.handle_theme_change(change, window, cx),
            Change::AgentColor(provider, color) => {
                self.appearance.agent_colors.set(provider, color);
                self.appearance.agent_hex[provider as usize].update(cx, |state, cx| {
                    state.set_value(format!("{color:06X}"), window, cx);
                });
                self.schedule_save(cx);
            }
            Change::Model(_)
            | Change::Effort(_)
            | Change::Access(_)
            | Change::Plan(_)
            | Change::Shell(_)
            | Change::Wallpaper(_) => {}
        }
    }

    fn handle_wallpaper_change(&mut self, change: WallpaperChange, cx: &mut Context<Self>) {
        match change {
            WallpaperChange::Choose => self.choose_wallpaper(cx),
            WallpaperChange::Settings(settings) => {
                self.wallpaper.settings = settings;
                self.schedule_save(cx);
            }
            WallpaperChange::Remove => {
                self.wallpaper.clear();
                self.save_immediately(cx);
            }
        }
    }

    fn handle_theme_change(
        &mut self,
        change: ThemeChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                self.apply_theme(window, cx);
                self.schedule_save(cx);
            }
            ThemeChange::Glass(glass) => {
                self.appearance.theme_choice.glass = glass;
                self.apply_theme(window, cx);
                self.schedule_save(cx);
            }
            ThemeChange::Theme(index) => {
                self.appearance.theme_menu_open = false;
                self.appearance
                    .theme_choice
                    .choose(&self.appearance.themes[index]);
                self.apply_theme(window, cx);
                self.schedule_save(cx);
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
            defaults: self.defaults,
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
            window: Some(self.window_place),
            looks: self.looks.clone(),
            layout: Layout {
                sidebar_open: self.sidebar_open(),
                card_width: self.panes.card_width,
                column_width: self.panes.column_width,
                terminal_width: self.panes.terminal_width,
                terminal_height: self.panes.terminal_height,
            },
        }
    }

    pub(super) fn read_desktop_shade(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |shell, cx| {
            let shade = cx.background_spawn(async { desktop::shade() }).await;
            shell
                .update_in(cx, |shell, window, cx| {
                    theme::set_desktop(shade);
                    shell.apply_theme(window, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn save_now(&mut self, cx: &mut Context<Self>) {
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        if matches!(persistence.state, SaveState::Clean) {
            return;
        }
        let path = persistence.path.clone();
        persistence.state = SaveState::Clean;
        let snapshot = self.to_saved_settings(cx);
        if let Err(error) = saved::store(&path, &snapshot) {
            eprintln!("kratos: settings not saved to {}: {error}", path.display());
        }
    }

    pub(super) fn save_immediately(&mut self, cx: &mut Context<Self>) {
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        persistence.generation += 1;
        persistence.state = SaveState::Dirty;
        self.save_now(cx);
    }

    pub(super) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        const SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
        let Some(persistence) = self.persistence.as_mut() else {
            return;
        };
        persistence.generation += 1;
        let generation = persistence.generation;
        let task = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            shell
                .update(cx, |shell, cx| {
                    if let Some(persistence) = &shell.persistence
                        && persistence.generation == generation
                    {
                        shell.save_now(cx);
                    }
                })
                .ok();
        });
        if let Some(persistence) = self.persistence.as_mut() {
            persistence.state = SaveState::Scheduled { _task: task };
        }
    }
}

pub(super) fn map_window_appearance(appearance: WindowAppearance) -> theme::Appearance {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => theme::Appearance::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => theme::Appearance::Dark,
    }
}
