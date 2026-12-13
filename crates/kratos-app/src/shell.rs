use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    rc::Rc,
};

mod attaching;
mod conversation;
mod git_link;
mod live_link;
mod navigation;
mod palette;
mod panes;
mod settings;
mod teams;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, ScrollHandle, SharedString, Size, StyleRefinement, Styled,
    Subscription, Task, Window, div, px,
};
use gpui_base::input::TextareaState;

use self::{
    conversation::composer_input,
    panes::{DragState, FRAME_MARGIN, PaneState, panel_origin, panel_size},
    settings::{AppearanceState, Persistence, map_window_appearance},
};
use crate::{
    access::{AccessPicker, Pick},
    appearance::ThemeSettings,
    code::CodeStyle,
    composer::{self, reply_composer},
    engine::Engine,
    environment::{Environment, EnvironmentEvent},
    home::home,
    keys::{self, AppCommand, HistoryStep, PaneCommand, TabCommand},
    markdown::{InlineCode, Scope},
    motion,
    palette::{self as command_palette, Palette},
    picker::{ChipPlace, ModelPicker, PickerEvent},
    pull_page::PullPage,
    pulls_page::{OpenPull, PullsPage},
    ring::ContextMeter,
    saved::{Look, Saved, WindowPlace},
    settings_page::{Settings, settings_page},
    sidebar::{self, EngineLink},
    team::{self as team_dialog, Team, TeamDialog, TeamTarget},
    theme, themes,
    thread::thread,
    threads::{Place, Tab, Thread, ThreadDefaults, ThreadId, WorkspaceTarget},
    title_bar::{self, title_bar},
    tree::FileTree,
    ui::{self, WindowAction},
    updates::UpdateBanner,
    usage::UsageStack,
    wallpaper::{Chosen, WallpaperLayer, WallpaperState},
    zed,
};

const PANEL_RADIUS: f32 = 12.;

type Callback<A> = Rc<dyn Fn(A, &mut Window, &mut App)>;
type Callback2<A, B> = Rc<dyn Fn(A, B, &mut Window, &mut App)>;

pub(super) enum EngineState {
    Checking,
    Connected(Engine),
    Unavailable,
}

impl EngineState {
    pub(super) fn connected(&self) -> Option<&Engine> {
        match self {
            Self::Connected(engine) => Some(engine),
            Self::Checking | Self::Unavailable => None,
        }
    }

    pub(super) fn link_status(&self) -> EngineLink {
        match self {
            Self::Checking => EngineLink::Looking,
            Self::Connected(_) => EngineLink::On,
            Self::Unavailable => EngineLink::Off,
        }
    }
}

pub(super) enum Overlay {
    None,
    Palette(Palette),
    Team(Box<TeamDialog>),
    ThreadMenu(ThreadId),
    Renaming(ThreadId, Entity<TextareaState>),
}

pub(super) enum CopyFeedback {
    None,
    Copied { key: SharedString, _clear: Task<()> },
}

impl CopyFeedback {
    fn key(&self) -> Option<&SharedString> {
        match self {
            Self::None => None,
            Self::Copied { key, .. } => Some(key),
        }
    }
}

pub(super) enum Playback {
    Idle,
    Running { _task: Task<()> },
}

pub(super) enum ProjectFiles {
    Unloaded,
    Loading(PathBuf),
    Loaded {
        root: PathBuf,
        files: Vec<SharedString>,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TeamSelection {
    #[default]
    None,
    Open(usize),
}

impl TeamSelection {
    pub(super) fn index(self) -> Option<usize> {
        match self {
            Self::None => None,
            Self::Open(index) => Some(index),
        }
    }
}

pub(crate) struct Shell {
    wallpaper: WallpaperState,
    threads: Vec<Thread>,
    next_id: ThreadId,
    tabs: Vec<Tab>,
    active: usize,
    message: Entity<TextareaState>,
    reply: Entity<TextareaState>,
    usage: Entity<UsageStack>,
    updates: Entity<UpdateBanner>,
    transcript: motion::Glide,
    playback: Playback,
    engine: EngineState,
    following: HashMap<ThreadId, Task<()>>,
    project: PathBuf,
    tree: FileTree,
    pulls: Entity<PullsPage>,
    pull_pages: Vec<Entity<PullPage>>,
    panes: PaneState,
    code_style: CodeStyle,
    sidebar_scroll: motion::Glide,
    defaults: ThreadDefaults,
    appearance: AppearanceState,
    picker: Entity<ModelPicker>,
    access_picker: Entity<AccessPicker>,
    context_meter: Entity<ContextMeter>,
    environment: Entity<Environment>,
    attachments: Vec<SharedString>,
    copied: CopyFeedback,
    teams: Vec<Team>,
    open_team: TeamSelection,
    tab_scroll: ScrollHandle,
    project_files: ProjectFiles,
    folded_sections: Vec<sidebar::Section>,
    overlay: Overlay,
    focus: FocusHandle,
    sidebar_motion: motion::Presence,
    window_place: WindowPlace,
    looks: BTreeMap<String, Look>,
    persistence: Option<Persistence>,
    _intercept: Subscription,
    _appearance_watch: Subscription,
}

impl Shell {
    pub(crate) fn new(
        wallpaper: Chosen,
        project: PathBuf,
        (saved, settings_path): (Saved, Option<PathBuf>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(cached) = settings_path
            .as_deref()
            .map(crate::usage::cache_path)
            .map(|path| crate::usage::load_cached(&path))
            .filter(|entries| !entries.is_empty())
        {
            cx.set_global(crate::usage::Subscriptions(cached));
        }
        let message = composer_input(composer::ROWS, "Ask anything", window, cx);
        let reply = composer_input(
            composer::REPLY_ROWS,
            "Reply, or steer the agent while it works",
            window,
            cx,
        );
        message.update(cx, |state, cx| state.focus(window, cx));
        let system_appearance = map_window_appearance(window.appearance());
        let code_style = zed::code_style(saved.theme.appearance(system_appearance));
        let panes = PaneState::new(&project, &saved, &code_style, window, cx);
        let appearance = AppearanceState::new(&saved, window, cx);
        let picker = cx.new(|cx| {
            let mut picker = ModelPicker::new(window, cx);
            picker.favorites = saved.favorites.clone();
            picker
        });
        cx.subscribe_in(&picker, window, |shell, _, event, window, cx| {
            match *event {
                PickerEvent::Chose(choice) => shell.apply_model_choice(choice, cx),
                PickerEvent::Closed => shell
                    .active_input()
                    .update(cx, |state, cx| state.focus(window, cx)),
                PickerEvent::FavoritesChanged => shell.schedule_save(cx),
            }
            cx.notify();
        })
        .detach();
        let on_access_pick = Self::callback(cx, |shell, pick, _, cx| {
            match pick {
                Pick::Access(access) => shell.set_access(access, cx),
                Pick::Plan(enabled) => shell.set_plan(enabled, cx),
            }
            cx.notify();
        });
        let access_picker = cx.new(|_| AccessPicker::new(on_access_pick));
        let on_choose_folder = Self::action(cx, |shell, _, cx| shell.choose_folder(cx));
        let environment = cx.new(|cx| Environment::new(project.clone(), on_choose_folder, cx));
        cx.subscribe(
            &environment,
            |shell, _, event: &EnvironmentEvent, cx| match event {
                EnvironmentEvent::FolderChanged(folder) => {
                    shell.sync_project_panes(folder.clone(), cx);
                }
            },
        )
        .detach();
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            weak.update(cx, |shell, cx| {
                shell.intercept_key(&event.keystroke, window, cx);
            })
            .ok();
        });
        let appearance_watch = cx.observe_window_appearance(window, |shell, window, cx| {
            shell.appearance.system_appearance = map_window_appearance(window.appearance());
            shell.apply_theme(window, cx);
        });
        let pulls = cx.new(|cx| PullsPage::new(project.clone(), window, cx));
        cx.subscribe_in(&pulls, window, |shell, _, open: &OpenPull, window, cx| {
            shell.open_pull(open.pull.clone(), open.opening, window, cx);
        })
        .detach();
        let mut threads = crate::sample_data::threads();
        if !project.as_os_str().is_empty() {
            let workspace = WorkspaceTarget::from_folder(project.clone());
            for thread in &mut threads {
                thread.workspace = workspace.clone();
            }
        }
        let mut shell = Self {
            wallpaper: WallpaperState::new(wallpaper, saved.wallpaper_settings),
            next_id: threads.len() as ThreadId,
            threads,
            tabs: vec![Tab::new(Place::Home)],
            active: 0,
            message,
            reply,
            usage: cx.new(|_| UsageStack::default()),
            updates: cx.new(UpdateBanner::new),
            transcript: motion::Glide::new(),
            playback: Playback::Idle,
            engine: EngineState::Checking,
            following: HashMap::new(),
            tree: FileTree::new(project.clone()),
            pulls,
            pull_pages: Vec::new(),
            project,
            panes,
            code_style,
            sidebar_scroll: motion::Glide::new(),
            defaults: saved.defaults,
            appearance,
            picker,
            access_picker,
            context_meter: cx.new(|_| ContextMeter::new()),
            environment,
            attachments: Vec::new(),
            copied: CopyFeedback::None,
            teams: crate::sample_data::teams(),
            open_team: TeamSelection::None,
            tab_scroll: ScrollHandle::new(),
            project_files: ProjectFiles::Unloaded,
            folded_sections: Vec::new(),
            overlay: Overlay::None,
            focus: cx.focus_handle(),
            sidebar_motion: motion::Presence::new(saved.layout.sidebar_open),
            window_place: WindowPlace::of(window.window_bounds()),
            looks: saved.looks,
            persistence: settings_path.map(Persistence::new),
            _intercept: intercept,
            _appearance_watch: appearance_watch,
        };
        shell.apply_theme(window, cx);
        shell.find_engine(cx);
        Self::read_desktop_shade(window, cx);
        shell.start_playback(cx);
        cx.observe_window_bounds(window, |shell, window, cx| {
            let place = WindowPlace::of(window.window_bounds());
            if place != shell.window_place {
                shell.window_place = place;
                shell.schedule_save(cx);
            }
        })
        .detach();
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak_close.update(cx, |shell, cx| shell.save_now(cx)).ok();
            true
        });
        shell
    }

    pub(super) fn sidebar_open(&self) -> bool {
        self.sidebar_motion.is_visible()
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let open = !self.sidebar_open();
        self.sidebar_motion.set_visible(open);
        self.schedule_save(cx);
        cx.notify();
    }

    fn place(&self) -> Place {
        self.tabs[self.active].place()
    }

    fn thread(&self, id: ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|thread| thread.id == id)
    }

    fn thread_mut(&mut self, id: ThreadId) -> Option<&mut Thread> {
        self.threads.iter_mut().find(|thread| thread.id == id)
    }

    fn current(&self) -> Option<&Thread> {
        match self.place() {
            Place::Thread(id) => self.thread(id),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => None,
        }
    }

    fn current_mut(&mut self) -> Option<&mut Thread> {
        match self.place() {
            Place::Thread(id) => self.thread_mut(id),
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => None,
        }
    }

    fn active_input(&self) -> &Entity<TextareaState> {
        match self.place() {
            Place::Thread(_) => &self.reply,
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                &self.message
            }
        }
    }

    fn action(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> WindowAction {
        let shell = cx.weak_entity();
        Rc::new(move |window, cx| {
            shell
                .update(cx, |shell, cx| {
                    handler(shell, window, cx);
                    cx.notify();
                })
                .ok();
        })
    }

    fn callback<A: 'static>(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, A, &mut Window, &mut Context<Self>) + 'static,
    ) -> Callback<A> {
        let shell = cx.weak_entity();
        Rc::new(move |arg, window, cx| {
            shell
                .update(cx, |shell, cx| handler(shell, arg, window, cx))
                .ok();
        })
    }

    fn callback2<A: 'static, B: 'static>(
        cx: &Context<Self>,
        handler: impl Fn(&mut Self, A, B, &mut Window, &mut Context<Self>) + 'static,
    ) -> Callback2<A, B> {
        let shell = cx.weak_entity();
        Rc::new(move |first, second, window, cx| {
            shell
                .update(cx, |shell, cx| handler(shell, first, second, window, cx))
                .ok();
        })
    }

    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = self
            .appearance
            .theme_choice
            .appearance(self.appearance.system_appearance);
        let name = self.appearance.theme_choice.name(appearance);
        theme::set(
            themes::find(&self.appearance.themes, name, appearance).palette,
            self.appearance.theme_choice.glass,
        );
        window.set_background_appearance(theme::backdrop());
        self.code_style = zed::code_style(appearance);
        cx.set_focus_ring(theme::focus_ring());
        self.panes
            .terminal
            .update(cx, |terminal, _| terminal.set_style(&self.code_style));
        for page in &self.pull_pages {
            page.update(cx, |page, _| page.set_style(&self.code_style));
        }
        cx.refresh_windows();
    }

    fn sync_pickers(&mut self, cx: &mut Context<Self>) {
        let defaults = self
            .current()
            .map_or(self.defaults, |thread| thread.defaults);
        let in_thread = self.current().is_some();
        let context = self.current().and_then(|thread| thread.context.fraction());
        self.context_meter
            .update(cx, |meter, _| meter.used = context);
        let colors = self.appearance.effort_colors;
        let place = if in_thread {
            ChipPlace::Thread
        } else {
            ChipPlace::NewThread
        };
        self.picker.update(cx, |picker, _| {
            picker.current = (defaults.model, defaults.effort());
            picker.colors = colors;
            picker.place = place;
        });
        self.access_picker.update(cx, |picker, _| {
            picker.current = defaults.access;
            picker.plan = defaults.plan;
            picker.place = place;
        });
    }

    fn wallpaper_layer(&mut self, window: &mut Window) -> Option<WallpaperLayer> {
        let open = self.sidebar_open();
        let panel = panel_size(window, open);
        self.wallpaper
            .prepare_layer(window, panel, panel_origin(open))
    }

    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.place() {
            Place::Home => home(
                &self.message,
                self.composer_controls(window, cx),
                self.environment.clone(),
                self.wallpaper.dim_fraction(),
            )
            .into_any_element(),
            Place::Settings => {
                let terminal = self.panes.terminal.read(cx);
                let on_change = Self::callback(cx, Self::handle_settings_change);
                settings_page(
                    &Settings {
                        model: self.defaults.model,
                        effort: self.defaults.effort(),
                        colors: self.appearance.effort_colors,
                        color_slot: self.appearance.color_slot,
                        color_hex: self.appearance.color_hex.clone(),
                        agent_colors: self.appearance.agent_colors,
                        agent_hex: self.appearance.agent_hex.clone(),
                        access: self.defaults.access,
                        plan: self.defaults.plan,
                        wallpaper: self.wallpaper.path().map(ui::file_name),
                        wallpaper_settings: self.wallpaper.settings,
                        shells: terminal.shell_names(),
                        shell: terminal.default_shell(),
                        scroll: self.appearance.settings_scroll.clone(),
                        themes: ThemeSettings {
                            themes: self.appearance.themes.clone(),
                            choice: self.appearance.theme_choice.clone(),
                            showing: self
                                .appearance
                                .theme_choice
                                .appearance(self.appearance.system_appearance),
                            open: self.appearance.theme_menu_open,
                            scroll: self.appearance.theme_list_scroll.clone(),
                        },
                    },
                    &on_change,
                )
                .into_any_element()
            }
            Place::PullRequests => self
                .pulls
                .clone()
                .cached(StyleRefinement::default().size_full())
                .into_any_element(),
            Place::PullRequest(number) => self.pull_page(number, cx).map_or_else(
                || div().into_any_element(),
                |page| {
                    page.clone()
                        .cached(StyleRefinement::default().size_full())
                        .into_any_element()
                },
            ),
            Place::Thread(id) => {
                let Some(current) = self.thread(id) else {
                    return div().into_any_element();
                };
                let on_action = Self::callback2(cx, Self::handle_entry_action);
                let scope = Scope {
                    style: &self.code_style,
                    act: &on_action,
                    copied: self.copied.key(),
                    agent_color: self
                        .appearance
                        .agent_colors
                        .rgb(current.defaults.model.maker),
                    code: InlineCode::Tinted,
                    text_size: crate::markdown::TEXT_SIZE,
                };
                let composer = reply_composer(
                    &self.reply,
                    self.composer_controls(window, cx),
                    Self::composer_banner(current, cx),
                );
                thread(
                    &current.entries,
                    &self.transcript,
                    &scope,
                    composer.into_any_element(),
                )
                .into_any_element()
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" || !self.panes.dock.is_sheet_open() {
            return;
        }
        if self.panes.dock.is_full_sheet() {
            self.panes.dock.unfull_sheet();
        } else {
            self.panes.dock.close_sheet();
        }
        let _ = window;
        cx.notify();
    }

    pub(super) fn run_command(
        &mut self,
        command: AppCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            AppCommand::NewThread => self.navigate_to(Place::Home, window, cx),
            AppCommand::NewTeam => self.open_team(TeamTarget::New, window, cx),
            AppCommand::OpenPalette => self.open_palette(window, cx),
            AppCommand::Settings => self.navigate_to(Place::Settings, window, cx),
            AppCommand::Fullscreen => window.toggle_fullscreen(),
            AppCommand::Tab(tab) => self.run_tab_command(tab, window, cx),
            AppCommand::History(step) => self.run_history_step(step, window, cx),
            AppCommand::Pane(pane) => self.run_pane_command(pane, window, cx),
        }
        cx.notify();
    }

    fn run_tab_command(&mut self, tab: TabCommand, window: &mut Window, cx: &mut Context<Self>) {
        match tab {
            TabCommand::New => self.new_tab(window, cx),
            TabCommand::Close => self.close_tab(self.active, window, cx),
        }
    }

    fn run_history_step(&mut self, step: HistoryStep, window: &mut Window, cx: &mut Context<Self>) {
        match step {
            HistoryStep::Back => self.tabs[self.active].back(),
            HistoryStep::Forward => self.tabs[self.active].forward(),
        }
        self.sync_after_navigation(window, cx);
    }

    fn run_pane_command(&mut self, pane: PaneCommand, window: &mut Window, cx: &mut Context<Self>) {
        match pane {
            PaneCommand::Sidebar => self.toggle_sidebar(cx),
            PaneCommand::Terminal => self.toggle_terminal(window, cx),
            PaneCommand::Details => self.toggle_card(),
            PaneCommand::Code => self.panes.dock.open_sheet(),
            PaneCommand::Changes => self.show_changes(),
        }
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_pickers(cx);
        self.sync_pulls_in_tabs(cx);
        self.watch_git(cx);
        let wallpaper_layer = if self.place() == Place::Home {
            self.wallpaper_layer(window)
        } else {
            None
        };
        let sidebar_progress = self.sidebar_motion.progress(window);
        let content = div()
            .relative()
            .size_full()
            .child(self.content(window, cx))
            .with_animation(
                SharedString::from(format!("screen-{}-{:?}", self.active, self.place())),
                motion::appear(motion::SCREEN_ENTER_DURATION),
                |screen, progress| {
                    screen
                        .opacity(progress)
                        .top(px(motion::SCREEN_ENTER_OFFSET_Y * (1. - progress)))
                },
            )
            .into_any_element();
        let content = self.wrap_with_panes(content, window, cx);
        let overlay = match &self.overlay {
            Overlay::Palette(palette) => Some(
                command_palette::render(
                    palette,
                    &self.filtered_commands(cx),
                    Self::callback(cx, Self::execute_command),
                    Self::action(cx, Self::close_palette),
                )
                .into_any_element(),
            ),
            Overlay::Team(dialog) => Some(
                team_dialog::render(
                    dialog,
                    team_dialog::Place {
                        project: ui::file_name(&self.project),
                        machine: "This machine",
                        named: self.team_named(cx),
                    },
                    Self::callback(cx, Self::handle_team_action),
                )
                .into_any_element(),
            ),
            Overlay::None | Overlay::ThreadMenu(_) | Overlay::Renaming(..) => None,
        };
        let root = div()
            .id("shell")
            .key_context("Kratos")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::window_tint())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            .on_action(|_: &keys::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &keys::FocusPrevious, window, cx| window.focus_prev(cx))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                shell.on_key(event, window, cx)
            }))
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                if !matches!(shell.panes.drag, DragState::Idle) {
                    shell.resize_pane(event.position, window);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _: &MouseUpEvent, _, cx| {
                    if !matches!(shell.panes.drag, DragState::Idle) {
                        shell.panes.drag = DragState::Idle;
                        shell.schedule_save(cx);
                    }
                }),
            );
        bind_commands(root, cx)
            .child(title_bar(self.title_bar_props(window, cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar_progress > 0., |row| {
                        row.child(
                            div()
                                .w(px(sidebar::WIDTH * sidebar_progress))
                                .flex_none()
                                .flex()
                                .overflow_hidden()
                                .opacity(sidebar_progress)
                                .child(
                                    div()
                                        .ml(px(-sidebar::WIDTH * (1. - sidebar_progress)))
                                        .flex()
                                        .child(self.render_sidebar(cx)),
                                ),
                        )
                    })
                    .child(main_panel(
                        wallpaper_layer,
                        window.viewport_size(),
                        sidebar_progress,
                        content,
                    )),
            )
            .when(self.place() == Place::Home, |shell| {
                shell.child(
                    div()
                        .absolute()
                        .top(px(title_bar::HEIGHT + 10.))
                        .right(px(FRAME_MARGIN + 10.))
                        .child(self.updates.clone()),
                )
            })
            .children(overlay)
    }
}

fn bind_commands(
    mut el: gpui::Stateful<gpui::Div>,
    cx: &Context<Shell>,
) -> gpui::Stateful<gpui::Div> {
    macro_rules! on_cmd {
        ($action:ty, $cmd:expr) => {
            el = el.on_action(cx.listener(|shell, _: &$action, window, cx| {
                shell.run_command($cmd, window, cx);
            }));
        };
    }
    on_cmd!(keys::NewThread, AppCommand::NewThread);
    on_cmd!(keys::NewTab, AppCommand::Tab(TabCommand::New));
    on_cmd!(keys::CloseTab, AppCommand::Tab(TabCommand::Close));
    on_cmd!(keys::OpenPalette, AppCommand::OpenPalette);
    on_cmd!(keys::ToggleSidebar, AppCommand::Pane(PaneCommand::Sidebar));
    on_cmd!(
        keys::ToggleTerminal,
        AppCommand::Pane(PaneCommand::Terminal)
    );
    on_cmd!(keys::ToggleDetails, AppCommand::Pane(PaneCommand::Details));
    on_cmd!(keys::ViewChanges, AppCommand::Pane(PaneCommand::Changes));
    on_cmd!(keys::GoBack, AppCommand::History(HistoryStep::Back));
    on_cmd!(keys::GoForward, AppCommand::History(HistoryStep::Forward));
    on_cmd!(keys::OpenSettings, AppCommand::Settings);
    on_cmd!(keys::ToggleFullscreen, AppCommand::Fullscreen);
    el
}

fn main_panel(
    wallpaper: Option<WallpaperLayer>,
    viewport: Size<Pixels>,
    sidebar_progress: f32,
    content: AnyElement,
) -> impl IntoElement {
    let has_wallpaper = wallpaper.is_some();
    let left = sidebar::WIDTH * sidebar_progress + FRAME_MARGIN * (1. - sidebar_progress);
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .ml(px(FRAME_MARGIN * (1. - sidebar_progress)))
        .mr(px(FRAME_MARGIN))
        .mb(px(FRAME_MARGIN))
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(theme::ink(0.07))
        .when(!has_wallpaper, |panel| panel.bg(theme::glass()))
        .overflow_hidden()
        .children(wallpaper.map(|layer| {
            div()
                .absolute()
                .left(px(-left))
                .top(px(-title_bar::HEIGHT))
                .w(viewport.width)
                .h(viewport.height)
                .child(layer.render())
        }))
        .child(div().absolute().size_full().child(content))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::settings_page::{Change, WallpaperChange};

    #[gpui::test]
    fn clicking_no_project_clears_the_project_without_crashing(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen {
                    path: None,
                    image: None,
                },
                project.clone(),
                (Saved::default(), None),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        let trigger = cx
            .debug_bounds("env-folder")
            .expect("project folder selector is drawn");
        cx.simulate_click(trigger.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let no_project = cx
            .debug_bounds("env-no-project")
            .expect("No project choice is drawn");
        cx.simulate_click(no_project.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(
            shell.read_with(cx, |shell, _| shell.project.as_os_str().is_empty()),
            "project cleared"
        );
    }

    #[gpui::test]
    fn removing_wallpaper_saves_before_the_debounce_timer_fires(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("app-settings.json");
        let initial = Saved {
            wallpaper: Some(PathBuf::from("pictures/old.jpg")),
            ..Saved::default()
        };
        crate::saved::store(&settings_path, &initial).unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen {
                    path: initial.wallpaper.clone(),
                    image: None,
                },
                PathBuf::new(),
                (initial.clone(), Some(settings_path.clone())),
                window,
                cx,
            )
        });
        shell.update_in(cx, |shell, window, cx| {
            shell.handle_settings_change(Change::Wallpaper(WallpaperChange::Remove), window, cx);
        });
        let loaded = crate::saved::load(&settings_path);
        assert_eq!(
            loaded.wallpaper, None,
            "wallpaper change must persist immediately even if the window closes right away"
        );
    }

    #[gpui::test]
    fn save_now_flushes_a_pending_debounced_save(cx: &mut TestAppContext) {
        cx.update(gpui_base::init);
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("app-settings.json");
        let initial = Saved::default();
        crate::saved::store(&settings_path, &initial).unwrap();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(
                Chosen {
                    path: None,
                    image: None,
                },
                PathBuf::new(),
                (initial.clone(), Some(settings_path.clone())),
                window,
                cx,
            )
        });
        shell.update_in(cx, |shell, _, cx| {
            shell.defaults.plan = !initial.defaults.plan;
            shell.schedule_save(cx);
            shell.save_now(cx);
        });
        let loaded = crate::saved::load(&settings_path);
        assert_eq!(loaded.defaults.plan, !initial.defaults.plan);
    }
}
