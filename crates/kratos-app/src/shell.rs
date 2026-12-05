//! The window: a frame (title bar, sidebar, margins) of tinted glass over the system's blur of whatever is behind the
//! window, and the rounded main panel, which shows the wallpaper at home and frosted glass elsewhere. The shell owns
//! the threads, the tabs that show them, and the panes at the right: the session card, the code sheet and the
//! terminal.

use std::{collections::HashMap, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

mod attaching;
mod git_link;
mod live_link;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, AppContext, Bounds, ClipboardItem, Context, Div, Entity,
    FocusHandle, Focusable, ImageSource, InteractiveElement, IntoElement, KeyDownEvent, Keystroke,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathPromptOptions,
    Pixels, Render, RenderImage, ScrollHandle, SharedString, Size, StatefulInteractiveElement,
    StyleRefinement, Styled, Subscription, Task, Window, div, img, point, px, size,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    access::{Access, AccessPicker, Pick},
    agent::{self, Act, OnAct, Status, Turn},
    appearance::{self, ThemeSettings},
    attached,
    code::CodeStyle,
    composer::{self, Controls, SendAction, State, attachment, reply_composer},
    desktop,
    effort::{self, Colors, Effort, Slot},
    engine::{self, Engine},
    environment::Environment,
    git_tab::{GitEvent, GitTab},
    home::{home, wallpaper_focus},
    keys,
    markdown::{InlineCode, Scope},
    motion,
    palette::{self, Command, Mark, Palette, Run},
    picker::{Choice, ModelPicker, PickerEvent},
    provider::{AgentColors, Model, Provider},
    pull_page::PullPage,
    pulls::PullRequest,
    pulls_page::{DraggedPull, OpenPull, Opening, PullsPage},
    saved::{self, Layout, Saved, WindowPlace},
    search::{self, Results},
    session::{self, Section},
    settings_page::{Change, Settings, ThemeChange, WallpaperChange, settings_page},
    sheet::{self, Action, Contents, OpenIn, Searched, Side, View, sheet},
    sidebar::{self, EngineLink, Row, SideAct, sidebar},
    stir::Stir,
    terminal_panel::{self, TerminalEvent, TerminalPanel},
    theme,
    themes::{self, Theme, ThemeChoice},
    thread::{thread, title_from},
    threads::{self, Entry, Place, Tab, Thread, ThreadId},
    title_bar::{self, Bar, DropPull, TabAct, TabLabel, TabMark, title_bar},
    tree::FileTree,
    updates::Updates,
    usage::UsageStack,
    wallpaper::{self, Look, Wallpaper},
    zed,
};

/// How much of the sidebar's tint is left at its right edge over the wallpaper.
const RAIL_EDGE: f32 = 0.65;
/// The gap around the panes at the right of the main panel.
const PANE_GAP: f32 = 10.;
/// The narrowest the conversation gets beside a pane before the pane covers it instead.
const READABLE: f32 = 480.;
/// How wide the strip along a pane's edge is that drags it bigger or smaller.
const EDGE: f32 = 8.;
/// How long typing must pause before the project is searched.
const SEARCH_PAUSE: Duration = Duration::from_millis(160);
/// How long a copy button shows its check.
const COPIED_FOR: Duration = Duration::from_millis(1500);

pub(crate) struct Shell {
    wallpaper: Option<Wallpaper>,
    wallpaper_path: Option<PathBuf>,
    wallpaper_look: Look,
    threads: Vec<Thread>,
    next_id: ThreadId,
    tabs: Vec<Tab>,
    active: usize,
    /// The new-thread composer's message, and the reply capsule's.
    message: Entity<TextareaState>,
    reply: Entity<TextareaState>,
    usage: Entity<UsageStack>,
    updates: Entity<Updates>,
    transcript: motion::Glide,
    /// Moves the agents' turns on, tick by tick, while any is working.
    playback: Option<Task<()>>,
    /// The engine on this machine, once it has answered.
    engine: Option<Engine>,
    /// Whether the look for the engine has finished, so a missing engine means it isn't running.
    engine_looked: bool,
    /// What the engine reports for each thread it runs, folded in as it arrives.
    following: HashMap<ThreadId, Task<()>>,
    /// Queued messages that became due while the turns moved on, waiting to go to the engine.
    outbox: Vec<ThreadId>,
    project: PathBuf,
    tree: FileTree,
    pulls: Entity<PullsPage>,
    /// The pull requests opened in their own tabs.
    pull_pages: Vec<Entity<PullPage>>,
    /// The right-hand column: the code sheet and the file it shows, and the terminal under it.
    sheet_open: bool,
    /// The sheet covers the whole panel, for reading code or a diff at full width.
    sheet_full: bool,
    view: Option<View>,
    /// Which list the sheet's side shows, and the Changes tab that lists what git sees.
    side: Side,
    git: Entity<GitTab>,
    terminal: Entity<TerminalPanel>,
    terminal_open: bool,
    terminal_height: f32,
    /// Whether the session card shows: by the user's choice once they toggle it, and otherwise once the thread has
    /// changed a file.
    session_open: Option<bool>,
    hidden: Vec<Section>,
    /// The widths the user dragged the card and the column to, and the drag under way, if any.
    card_width: f32,
    column_width: f32,
    /// The column's width when it holds only the terminal.
    terminal_width: f32,
    resizing: Option<Resizing>,
    open_in: Entity<OpenIn>,
    code_style: CodeStyle,
    /// The project search: its box, the query it holds, what was found for which query, and the search under way.
    search: Entity<TextareaState>,
    query: String,
    results: Option<(String, Results)>,
    searching: Option<Task<()>>,
    sheet_scroll: motion::Glide,
    sidebar_scroll: motion::Glide,
    settings_scroll: motion::Glide,
    theme_list_scroll: ScrollHandle,
    theme_menu_open: bool,
    sidebar_open: bool,
    /// What a new thread starts with.
    model: Model,
    effort: Effort,
    access: Access,
    plan: bool,
    effort_colors: Colors,
    /// The meter color the settings page is changing, and the box its hex is typed in.
    color_slot: Slot,
    color_hex: Entity<TextareaState>,
    agent_colors: AgentColors,
    /// The boxes each company's agent color is typed in, in the order of `Provider::ALL`.
    agent_hex: [Entity<TextareaState>; Provider::ALL.len()],
    picker: Entity<ModelPicker>,
    access_picker: Entity<AccessPicker>,
    environment: Entity<Environment>,
    /// The files to send with the next message.
    attachments: Vec<SharedString>,
    /// The copy button that shows its check, and the timer that clears it.
    copied: Option<SharedString>,
    copied_reset: Option<Task<()>>,
    palette: Option<Palette>,
    /// The project's files, for the palette, once read.
    files: Option<Vec<SharedString>>,
    thread_menu: Option<ThreadId>,
    renaming: Option<(ThreadId, Entity<TextareaState>)>,
    focus: FocusHandle,
    /// What the settings file holds, or will once the write under way lands; the file's place; and that write, which
    /// waits a moment so a drag writes once when it stops rather than on every frame.
    saved: Saved,
    /// Where the window is, kept for the settings file.
    window_place: Option<WindowPlace>,
    settings: Option<PathBuf>,
    saving: Option<Task<()>>,
    /// The sidebar, the session card and the right-hand column sliding in and out as they open and close.
    sidebar_motion: motion::Presence,
    card_motion: motion::Presence,
    column_motion: motion::Presence,
    /// What the column held when last open, so it keeps showing it while it slides away: the sheet, the terminal.
    column_held: (bool, bool),
    /// Hears keys before any binding does; dropping it stops that.
    _intercept: Subscription,
    themes: Rc<Vec<Theme>>,
    theme_choice: ThemeChoice,
    system_appearance: theme::Appearance,
    _appearance_watch: Subscription,
    /// What the system was last told to show behind the window, so it is told again only when the glass changes.
    backdrop: Option<gpui::WindowBackgroundAppearance>,
}

/// A pane edge that can be dragged.
#[derive(Clone, Copy)]
enum Pane {
    Card,
    Column,
    /// The terminal's top edge, when it shares the column with the sheet.
    Terminal,
}

/// A drag of a pane's edge: where it started and how big the pane was then.
#[derive(Clone, Copy)]
struct Resizing {
    pane: Pane,
    from: Pixels,
    from_size: f32,
}

/// The wallpaper dithered for this frame, and where it sits in the main panel.
struct Picture {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
    /// What the agents are doing, which moves the picture like paper in the wind.
    stir: Stir,
    /// The share of the panel, from its foot, over which the picture fades into the window's color.
    fade: f32,
}

impl Shell {
    /// The window, set up as `saved` says, which it keeps up to date in the settings file at its side.
    pub(crate) fn new(
        wallpaper: Option<(Wallpaper, PathBuf)>,
        project: PathBuf,
        (saved, settings): (Saved, Option<PathBuf>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = input(
            composer::ROWS,
            "Ask anything, @ to mention a file or agent",
            window,
            cx,
        );
        let reply = input(
            composer::REPLY_ROWS,
            "Reply, or steer the agent while it works",
            window,
            cx,
        );
        message.update(cx, |state, cx| state.focus(window, cx));
        let search = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search files and code");
            state.set_editor_style(composer::editor_style());
            state
        });
        cx.subscribe_in(&search, window, |shell, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                shell.run_search(cx);
            }
        })
        .detach();
        let code_style =
            zed::code_style(saved.theme.appearance(appearance_of(window.appearance())));
        let terminal = cx.new(|cx| {
            let mut terminal = TerminalPanel::new(project.clone(), &code_style, cx);
            let shell = terminal
                .shell_names()
                .iter()
                .position(|name| Some(*name) == saved.shell.as_deref());
            if let Some(index) = shell {
                terminal.set_default(index);
            }
            terminal
        });
        cx.subscribe_in(
            &terminal,
            window,
            |shell, _, event: &TerminalEvent, window, cx| match event {
                TerminalEvent::Empty => shell.hide_terminal(window, cx),
                TerminalEvent::Open { path, line } => match line {
                    Some(line) => shell.open_line(path.clone(), *line, cx),
                    None => shell.open_file(path.clone(), cx),
                },
            },
        )
        .detach();
        let picker = cx.new(|cx| {
            let mut picker = ModelPicker::new(window, cx);
            picker.favorites = saved.favorites.clone();
            picker
        });
        cx.subscribe_in(&picker, window, |shell, _, event, window, cx| {
            match *event {
                PickerEvent::Chose(choice) => shell.choose(choice),
                PickerEvent::Closed => shell
                    .input()
                    .update(cx, |state, cx| state.focus(window, cx)),
            }
            cx.notify();
        })
        .detach();
        let color_hex = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Hex, like 61AFEF");
            state.set_editor_style(composer::editor_style());
            state.set_value(
                format!("{:06X}", saved.colors.get(Slot::Level(0))),
                window,
                cx,
            );
            state
        });
        cx.subscribe(&color_hex, |shell, input, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            if let Some(color) = effort::parse_hex(&input.read(cx).value()) {
                shell.effort_colors.set(shell.color_slot, color);
                cx.notify();
            }
        })
        .detach();
        let agent_hex = Self::agent_hex_inputs(saved.agent_colors, window, cx);
        let weak = cx.weak_entity();
        let access_picker = cx.new(|_| {
            AccessPicker::new(Rc::new(move |pick, _, cx| {
                weak.update(cx, |shell, cx| {
                    match pick {
                        Pick::Access(access) => shell.set_access(access),
                        Pick::Plan(on) => shell.set_plan(on),
                    }
                    cx.notify();
                })
                .ok();
            }))
        });
        let weak = cx.weak_entity();
        let environment = cx.new(|_| {
            Environment::new(
                project.clone(),
                Rc::new(move |_, cx| {
                    weak.update(cx, |shell, cx| shell.choose_folder(cx)).ok();
                }),
            )
        });
        let shell = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            shell
                .update(cx, |shell, cx| {
                    shell.intercept(&event.keystroke, window, cx)
                })
                .ok();
        });
        let (wallpaper, wallpaper_path) = wallpaper.unzip();
        let appearance_watch = cx.observe_window_appearance(window, |shell, window, cx| {
            shell.system_appearance = appearance_of(window.appearance());
            shell.apply_theme(cx);
        });
        let threads = threads::samples();
        let theme_choice = saved.theme.clone();
        let pulls = cx.new(|cx| PullsPage::new(project.clone(), window, cx));
        cx.subscribe_in(&pulls, window, |shell, _, open: &OpenPull, window, cx| {
            shell.open_pull(open.pull.clone(), open.opening, window, cx);
        })
        .detach();
        let git = cx.new(|cx| GitTab::new(project.clone(), window, cx));
        cx.subscribe(&git, |shell, _, event: &GitEvent, cx| {
            shell.show_change(event, cx);
        })
        .detach();
        let mut shell = Self {
            wallpaper,
            wallpaper_path,
            wallpaper_look: saved.wallpaper_look,
            next_id: threads.len() as ThreadId,
            threads,
            tabs: vec![Tab::new(Place::Home)],
            active: 0,
            message,
            reply,
            usage: cx.new(|_| UsageStack::default()),
            updates: cx.new(Updates::new),
            transcript: motion::Glide::new(),
            playback: None,
            engine: None,
            engine_looked: false,
            following: HashMap::new(),
            outbox: Vec::new(),
            tree: FileTree::new(project.clone()),
            pulls,
            pull_pages: Vec::new(),
            project,
            sheet_open: false,
            sheet_full: false,
            view: None,
            side: Side::default(),
            git,
            terminal,
            terminal_open: false,
            terminal_height: saved.layout.terminal_height,
            session_open: None,
            hidden: Vec::new(),
            card_width: saved.layout.card_width,
            column_width: saved.layout.column_width,
            terminal_width: saved.layout.terminal_width,
            resizing: None,
            open_in: cx.new(|_| OpenIn::new()),
            code_style,
            search,
            query: String::new(),
            results: None,
            searching: None,
            sheet_scroll: motion::Glide::new(),
            sidebar_scroll: motion::Glide::new(),
            settings_scroll: motion::Glide::new(),
            theme_list_scroll: ScrollHandle::new(),
            theme_menu_open: false,
            sidebar_open: saved.layout.sidebar_open,
            model: saved.model,
            effort: saved.effort,
            access: saved.access,
            plan: saved.plan,
            effort_colors: saved.colors,
            color_slot: Slot::Level(0),
            color_hex,
            agent_colors: saved.agent_colors,
            agent_hex,
            picker,
            access_picker,
            environment,
            attachments: Vec::new(),
            copied: None,
            copied_reset: None,
            palette: None,
            files: None,
            thread_menu: None,
            renaming: None,
            focus: cx.focus_handle(),
            sidebar_motion: motion::Presence::new(saved.layout.sidebar_open),
            card_motion: motion::Presence::new(false),
            column_motion: motion::Presence::new(false),
            column_held: (false, false),
            window_place: Some(WindowPlace::of(window.window_bounds())),
            saved,
            settings,
            saving: None,
            _intercept: intercept,
            themes: Rc::new(themes::all()),
            theme_choice,
            system_appearance: appearance_of(window.appearance()),
            _appearance_watch: appearance_watch,
            backdrop: None,
        };
        shell.apply_theme(cx);
        shell.find_engine(cx);
        shell.read_desktop(cx);
        // A sample thread is still working, so the turns play from the start.
        shell.play(cx);
        cx.observe_window_bounds(window, |shell, window, cx| {
            shell.window_place = Some(WindowPlace::of(window.window_bounds()));
            shell.remember(cx);
        })
        .detach();
        shell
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

    /// The thread on screen, if a thread is.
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

    /// The input on screen: the reply capsule's in a thread, the new-thread composer's elsewhere.
    fn input(&self) -> &Entity<TextareaState> {
        match self.place() {
            Place::Thread(_) => &self.reply,
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                &self.message
            }
        }
    }

    /// Sends what the input on screen holds, with any attached files. From home it starts a thread; in a thread it
    /// adds to it, queues it while the agent is busy, or replaces the message being edited.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input().clone();
        let text: SharedString = input.read(cx).value().trim().to_owned().into();
        if text.is_empty() && self.attachments.is_empty() {
            return;
        }
        input.update(cx, |state, cx| state.clean(window, cx));
        let files = std::mem::take(&mut self.attachments);
        match self.place() {
            Place::Thread(id) => {
                let live = self.thread(id).is_some_and(|thread| self.runs_live(thread));
                let due = self
                    .thread_mut(id)
                    .is_some_and(|thread| send_in(thread, text, files, live));
                if due {
                    self.send_live(id, cx);
                }
            }
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                let id = self.next_id;
                self.next_id += 1;
                let title = if text.is_empty() {
                    files
                        .first()
                        .map(|file| attached::label(file))
                        .unwrap_or_default()
                } else {
                    title_from(&text)
                };
                let mut thread = Thread::new(id, title, self.model);
                thread.effort = self.effort;
                thread.access = self.access;
                thread.plan = self.plan;
                let live = self.runs_live(&thread);
                let due = send_in(&mut thread, text, files, live);
                self.threads.insert(0, thread);
                if due {
                    self.send_live(id, cx);
                }
                self.tabs[self.active].replace(Place::Thread(id));
                self.session_open = None;
                self.reply.update(cx, |state, cx| state.focus(window, cx));
            }
        }
        self.transcript.scroll_to_bottom();
        self.play(cx);
        cx.notify();
    }

    /// Starts moving the turns on. A playback already running is dropped, which stops it, so one moves them.
    fn play(&mut self, cx: &mut Context<Self>) {
        self.playback = Some(cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor().timer(agent::TICK).await;
                let working = shell.update(cx, |shell, cx| {
                    let working = shell.advance();
                    for id in std::mem::take(&mut shell.outbox) {
                        shell.send_live(id, cx);
                    }
                    if shell.current().is_some_and(Thread::is_working) {
                        shell.transcript.scroll_to_bottom();
                    }
                    cx.notify();
                    working
                });
                if !matches!(working, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Moves every working turn on one tick, and sends a thread's next queued message once its turn is done. Says
    /// whether any turn is still working.
    fn advance(&mut self) -> bool {
        let engine_on = self.engine.is_some();
        let outbox = &mut self.outbox;
        self.threads.iter_mut().fold(false, |working, thread| {
            let moving = thread.advance();
            if thread.status() == Status::Done && !thread.queued.is_empty() {
                let (text, files) = thread.queued.remove(0);
                let live = engine_on && engine::order(thread).is_some();
                if send_in(thread, text, files, live) {
                    outbox.push(thread.id);
                }
                return true;
            }
            moving | working
        })
    }

    /// Stops the agent in the thread on screen.
    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.current().map(|thread| thread.id) {
            self.stop_live(id, cx);
        }
        if let Some(turn) = self.current_mut().and_then(Thread::last_turn) {
            turn.stop();
        }
    }

    /// Sends a queued message now, stopping the turn it was waiting on.
    fn send_now(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        if index >= thread.queued.len() {
            return;
        }
        let (text, files) = thread.queued.remove(index);
        if let Some(turn) = thread.last_turn() {
            turn.stop();
        }
        let id = thread.id;
        self.stop_live(id, cx);
        let live = self.thread(id).is_some_and(|thread| self.runs_live(thread));
        let due = self
            .thread_mut(id)
            .is_some_and(|thread| send_in(thread, text, files, live));
        if due {
            self.send_live(id, cx);
        }
        self.transcript.scroll_to_bottom();
        self.play(cx);
    }

    /// Does what was asked of an entry in the thread on screen.
    fn act(&mut self, entry: usize, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Open(path) => self.open_file(path, cx),
            Act::CopyText { key, text } => self.copy(key, text.to_string(), cx),
            Act::Copy => {
                let text = match self.current().and_then(|thread| thread.entries.get(entry)) {
                    Some(Entry::You { text, .. }) => text.to_string(),
                    Some(Entry::Agent(turn)) => turn.text(),
                    None => return,
                };
                self.copy(agent::copy_key(entry), text, cx);
            }
            Act::Edit => self.edit(entry, window, cx),
            Act::Toggle(_) | Act::Fold(_) | Act::Answer(_) | Act::Retry => {
                self.act_on_turn(entry, act, cx)
            }
        }
        cx.notify();
    }

    fn act_on_turn(&mut self, entry: usize, act: Act, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        if act == Act::Retry {
            let asked = entry
                .checked_sub(1)
                .is_some_and(|at| matches!(thread.entries.get(at), Some(Entry::You { .. })));
            thread.entries.truncate(entry);
            if thread.engine.is_some() && asked {
                thread.entries.push(Entry::Agent(Turn::live()));
                let id = thread.id;
                self.send_live(id, cx);
                self.play(cx);
                return;
            }
            let turn = thread.turn(agent::SAMPLE);
            thread.entries.push(Entry::Agent(turn));
            self.play(cx);
            return;
        }
        let Some(Entry::Agent(turn)) = thread.entries.get_mut(entry) else {
            return;
        };
        match act {
            Act::Toggle(step) => turn.toggle(step),
            Act::Fold(run) => turn.fold(run),
            Act::Answer(answer) if turn.live.is_some() => {
                let request = turn.live_request();
                self.answer_live(request, answer, cx);
            }
            Act::Answer(answer) => {
                turn.answer(answer);
                let allowed = turn.allowed.clone();
                thread.allowed = allowed;
                self.play(cx);
            }
            _ => {}
        }
    }

    fn copy(&mut self, key: SharedString, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = Some(key);
        self.copied_reset = Some(cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            shell
                .update(cx, |shell, cx| {
                    shell.copied = None;
                    cx.notify();
                })
                .ok();
        }));
    }

    /// Puts one of your messages back in the reply box; sending replaces it and everything after it.
    fn edit(&mut self, entry: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.current_mut() else {
            return;
        };
        let Some(Entry::You { text, .. }) = thread.entries.get(entry) else {
            return;
        };
        let text = text.clone();
        thread.editing = Some(entry);
        self.reply.update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.focus(window, cx);
        });
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = self.current_mut() {
            thread.editing = None;
        }
        self.reply.update(cx, |state, cx| state.clean(window, cx));
    }

    fn choose(&mut self, choice: Choice) {
        let (model, effort) = match self.place() {
            Place::Thread(id) => {
                let Some(thread) = self.threads.iter_mut().find(|thread| thread.id == id) else {
                    return;
                };
                (&mut thread.model, &mut thread.effort)
            }
            Place::Home | Place::Settings | Place::PullRequests | Place::PullRequest(_) => {
                (&mut self.model, &mut self.effort)
            }
        };
        match choice {
            Choice::Model(chosen) => *model = chosen,
            Choice::Effort(chosen) => *effort = chosen,
        }
        // A model without the ultra levels runs at its highest instead.
        *effort = effort.within(*model);
    }

    /// Sets the access of the thread on screen, or of new threads. A turn under way follows it from its next command.
    fn set_access(&mut self, access: Access) {
        let Some(thread) = self.current_mut() else {
            self.access = access;
            return;
        };
        thread.access = access;
        if let Some(turn) = thread.last_turn() {
            turn.allow_all = access == Access::Yolo;
        }
    }

    /// Turns plan mode on or off for the thread on screen, or for new threads.
    fn set_plan(&mut self, on: bool) {
        match self.current_mut() {
            Some(thread) => thread.plan = on,
            None => self.plan = on,
        }
    }

    /// Asks the system for another project folder, and moves the file tree, search and new terminals to it.
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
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
                .update(cx, |shell, cx| {
                    shell.tree = FileTree::new(folder.clone());
                    shell.results = None;
                    shell.files = None;
                    shell.view = None;
                    shell
                        .environment
                        .update(cx, |environment, _| environment.folder = folder.clone());
                    shell
                        .terminal
                        .update(cx, |terminal, _| terminal.set_folder(folder.clone()));
                    shell
                        .pulls
                        .update(cx, |pulls, _| pulls.set_folder(folder.clone()));
                    shell.project = folder;
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Asks the system for a picture and shows it behind the home composer.
    fn choose_wallpaper(&mut self, cx: &mut Context<Self>) {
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
            let loaded = cx.background_executor().spawn({
                let path = path.clone();
                async move { wallpaper::load(&path) }
            });
            let Ok(picture) = loaded.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    shell.wallpaper = Some(picture);
                    shell.wallpaper_path = Some(path);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// A box for each company's agent color, showing it as hex. A color typed in it takes effect as soon as it is six
    /// hex digits.
    fn agent_hex_inputs(
        colors: AgentColors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Entity<TextareaState>; Provider::ALL.len()] {
        Provider::ALL.map(|provider| {
            let input = cx.new(|cx| {
                let mut state = TextareaState::new(window, cx)
                    .auto_grow(1, 1)
                    .placeholder("D97757");
                state.set_editor_style(composer::editor_style());
                state.set_value(format!("{:06X}", colors.get(provider)), window, cx);
                state
            });
            cx.subscribe(&input, move |shell, input, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                if let Some(color) = effort::parse_hex(&input.read(cx).value()) {
                    shell.agent_colors.set(provider, color);
                    cx.notify();
                }
            })
            .detach();
            input
        })
    }

    fn change_setting(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        match change {
            Change::Model(model) => {
                self.model = model;
                self.effort = self.effort.within(model);
            }
            Change::Effort(effort) => self.effort = effort,
            Change::Access(access) => self.access = access,
            Change::Plan(on) => self.plan = on,
            Change::Wallpaper(change) => self.change_wallpaper(change, cx),
            Change::Shell(index) => self
                .terminal
                .update(cx, |terminal, _| terminal.set_default(index)),
            Change::Palette(index) => {
                self.effort_colors = effort::PRESETS[index].colors;
                self.show_slot_hex(window, cx);
            }
            Change::ColorSlot(slot) => {
                self.color_slot = slot;
                self.show_slot_hex(window, cx);
            }
            Change::Theme(change) => self.change_theme(change, cx),
            Change::AgentColor(provider, color) => {
                self.agent_colors.set(provider, color);
                self.agent_hex[provider as usize].update(cx, |state, cx| {
                    state.set_value(format!("{color:06X}"), window, cx);
                });
            }
        }
        cx.notify();
    }

    fn change_wallpaper(&mut self, change: WallpaperChange, cx: &mut Context<Self>) {
        match change {
            WallpaperChange::Choose => self.choose_wallpaper(cx),
            WallpaperChange::Look(look) => self.wallpaper_look = look,
            WallpaperChange::Remove => {
                self.wallpaper = None;
                self.wallpaper_path = None;
            }
        }
    }

    /// Takes a change to the theme. The dropdown opens scrolled to the chosen theme, and closes on a pick.
    fn change_theme(&mut self, change: ThemeChange, cx: &mut Context<Self>) {
        match change {
            ThemeChange::Menu(open) => {
                self.theme_menu_open = open;
                if open {
                    let showing = self.theme_choice.appearance(self.system_appearance);
                    self.theme_list_scroll
                        .scroll_to_item(appearance::chosen_line(
                            &self.themes,
                            &self.theme_choice,
                            showing,
                        ));
                }
            }
            ThemeChange::Mode(mode) => {
                self.theme_choice.mode = mode;
                self.apply_theme(cx);
            }
            ThemeChange::Glass(glass) => {
                self.theme_choice.glass = glass;
                self.apply_theme(cx);
            }
            ThemeChange::Theme(index) => {
                self.theme_menu_open = false;
                self.theme_choice.choose(&self.themes[index]);
                self.apply_theme(cx);
            }
        }
    }

    /// Puts the chosen effort color's hex in the box it is typed in.
    fn show_slot_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hex = format!("{:06X}", self.effort_colors.get(self.color_slot));
        self.color_hex
            .update(cx, |state, cx| state.set_value(hex, window, cx));
    }

    /// The files the thread on screen changed, each with its latest diff.
    fn changes(&self) -> Vec<&'static crate::diff::Diff> {
        self.current().map(Thread::changes).unwrap_or_default()
    }

    /// Where the search stands for the query the box holds.
    fn search_state(&self) -> Searched<'_> {
        match &self.results {
            _ if self.query.is_empty() => Searched::Idle,
            Some((query, results)) if *query == self.query => Searched::Found(results),
            _ => Searched::Searching,
        }
    }

    /// Searches the project for what the search box holds, off the main thread. A newer search replaces one under
    /// way, so only the latest answers.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        self.query = query.clone();
        cx.notify();
        if query.is_empty() {
            self.searching = None;
            return;
        }
        let root = self.project.clone();
        self.searching = Some(cx.spawn(async move |shell, cx| {
            // Waits for a pause in typing, so each keystroke does not read the whole project.
            cx.background_executor().timer(SEARCH_PAUSE).await;
            let results = cx
                .background_executor()
                .spawn(async move {
                    let results = search::search(&root, &query);
                    (query, results)
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    shell.results = Some(results);
                    cx.notify();
                })
                .ok();
        }));
    }

    /// Opens `path` in the code sheet at the line a search `found`, scrolled so it shows a few lines down.
    fn open_line(&mut self, path: SharedString, found: u32, cx: &mut Context<Self>) {
        self.open_at(path, Some(found), cx);
        let above = found.saturating_sub(6) as f32;
        self.sheet_scroll
            .jump_to(above * self.code_style.line_height());
    }

    /// Opens `path` in the code sheet: its diff if the thread changed it, the file otherwise.
    fn open_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.open_at(path, None, cx);
        self.sheet_scroll.jump_to(0.);
    }

    fn open_at(&mut self, path: SharedString, found: Option<u32>, cx: &mut Context<Self>) {
        let diff = self
            .changes()
            .into_iter()
            .find(|diff| diff.path == path.as_ref());
        let view = View::open(path.clone(), diff, found, &self.project);
        let target = self.project.join(path.as_ref());
        let line = view.line();
        self.open_in
            .update(cx, |open_in, _| open_in.aim(target, line));
        self.tree.reveal(&path);
        self.view = Some(view);
        self.sheet_open = true;
        cx.notify();
    }

    /// An action that changes the shell and redraws it.
    fn action(
        cx: &Context<Self>,
        change: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Action {
        let shell = cx.weak_entity();
        Rc::new(move |window, cx| {
            shell
                .update(cx, |shell, cx| {
                    change(shell, window, cx);
                    cx.notify();
                })
                .ok();
        })
    }

    fn sheet_actions(cx: &Context<Self>) -> sheet::Actions {
        let shell = cx.weak_entity();
        let opener = cx.weak_entity();
        let open = cx.weak_entity();
        sheet::Actions {
            open: Rc::new(move |path, _, cx| {
                open.update(cx, |shell, cx| shell.open_file(path, cx)).ok();
            }),
            open_line: Rc::new(move |path, line, _, cx| {
                opener
                    .update(cx, |shell, cx| shell.open_line(path, line, cx))
                    .ok();
            }),
            folder: Rc::new(move |path, _, cx| {
                shell
                    .update(cx, |shell, cx| {
                        shell.tree.toggle(&path);
                        cx.notify();
                    })
                    .ok();
            }),
            close: Self::action(cx, |shell, _, _| shell.sheet_open = false),
            full_screen: Self::action(cx, |shell, _, _| shell.sheet_full = !shell.sheet_full),
            pick: {
                let shell = cx.weak_entity();
                Rc::new(move |line, extend, _, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            if let Some(view) = shell.view.as_mut() {
                                view.pick(line, extend);
                            }
                            cx.notify();
                        })
                        .ok();
                })
            },
            side: Self::side_action(cx),
            choose_folder: Self::action(cx, |shell, _, cx| shell.choose_folder(cx)),
            undo: Self::undo_action(cx),
            add_to_chat: Self::action(cx, |shell, window, cx| {
                if let Some(lines) = shell.view.as_mut().and_then(View::take_picked) {
                    shell.attachments.push(lines);
                    shell
                        .input()
                        .update(cx, |input, cx| input.focus(window, cx));
                }
            }),
        }
    }

    /// Whether the session card shows: never under the right-hand column, and otherwise as the user chose or once
    /// the thread has changed a file.
    fn card_shown(&self, changes: &[&'static crate::diff::Diff]) -> bool {
        !self.sheet_open && !self.terminal_open && self.session_open.unwrap_or(!changes.is_empty())
    }

    fn toggle_card(&mut self) {
        if self.current().is_none() {
            return;
        }
        let shown = self.card_shown(&self.changes());
        if !shown {
            self.sheet_open = false;
            self.terminal_open = false;
        }
        self.session_open = Some(!shown);
    }

    fn toggle_section(&mut self, section: Section) {
        match self.hidden.iter().position(|&each| each == section) {
            Some(index) => {
                self.hidden.remove(index);
            }
            None => self.hidden.push(section),
        }
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.terminal_open {
            self.hide_terminal(window, cx);
        } else {
            self.terminal_open = true;
            self.terminal
                .update(cx, |terminal, cx| terminal.open(window, cx));
        }
        cx.notify();
    }

    fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_open = false;
        let input = self.input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Follows a drag of a pane's edge to `at`, keeping the pane between its smallest and biggest.
    fn resize(&mut self, at: gpui::Point<Pixels>, window: &Window) {
        let Some(drag) = self.resizing else {
            return;
        };
        let panel = panel_size(window, self.sidebar_open);
        match drag.pane {
            Pane::Card => {
                let width = drag.from_size + f32::from(drag.from - at.x);
                self.card_width = width.clamp(session::NARROWEST, session::WIDEST);
            }
            Pane::Column => {
                let width = drag.from_size + f32::from(drag.from - at.x);
                let widest = f32::from(panel.width) - READABLE - PANE_GAP * 2.;
                if self.sheet_open {
                    self.sheet_full = false;
                    self.column_width = width.clamp(sheet::NARROWEST, widest.max(sheet::NARROWEST));
                } else {
                    self.terminal_width = width.clamp(
                        terminal_panel::NARROWEST,
                        widest.max(terminal_panel::NARROWEST),
                    );
                }
            }
            Pane::Terminal => {
                let height = drag.from_size + f32::from(drag.from - at.y);
                let highest = f32::from(panel.height) - PANE_GAP * 2. - 160.;
                self.terminal_height =
                    height.clamp(terminal_panel::LOWEST, highest.max(terminal_panel::LOWEST));
            }
        }
    }

    /// A strip along a pane's edge, which starts a drag of the pane's size when pressed.
    fn edge(pane: Pane, from_size: f32, cx: &Context<Self>) -> impl IntoElement {
        let strip = div().id(match pane {
            Pane::Card => "card-edge",
            Pane::Column => "column-edge",
            Pane::Terminal => "terminal-edge",
        });
        let strip = match pane {
            Pane::Terminal => strip
                .h(px(PANE_GAP))
                .w_full()
                .flex_none()
                .cursor_row_resize(),
            Pane::Card | Pane::Column => strip.w(px(EDGE)).flex_none().cursor_col_resize(),
        };
        strip.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                let from = match pane {
                    Pane::Terminal => event.position.y,
                    Pane::Card | Pane::Column => event.position.x,
                };
                shell.resizing = Some(Resizing {
                    pane,
                    from,
                    from_size,
                });
                cx.stop_propagation();
            }),
        )
    }

    /// A pane at the right of the main panel with its edge strip beside it, `right` in from the panel's edge.
    fn pane(
        pane: Pane,
        width: f32,
        right: f32,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .absolute()
            .right(px(right))
            .w(px(width + EDGE))
            .flex()
            .child(Self::edge(pane, width, cx))
            .child(div().flex_1().min_w_0().flex().flex_col().child(content))
    }

    /// The right-hand column: the code sheet over the terminal, or either alone, as `(sheet_open, terminal_open)`
    /// says.
    fn column(
        &self,
        width: f32,
        (sheet_open, terminal_open): (bool, bool),
        cx: &Context<Self>,
    ) -> Div {
        let changes = self.changes();
        let sheet = sheet_open.then(|| {
            div().flex_1().min_h_0().child(sheet(
                Contents {
                    side: self.side,
                    git: &self.git,
                    changed: self.git.read(cx).count(),
                    view: self.view.as_ref(),
                    rows: self.tree.rows(),
                    changes: &changes,
                    search: &self.search,
                    search_state: self.search_state(),
                    scroll: &self.sheet_scroll,
                    width,
                    full: self.sheet_full,
                },
                self.open_in.clone(),
                &self.code_style,
                &Self::sheet_actions(cx),
            ))
        });
        let terminal = terminal_open.then(|| {
            let height = if sheet_open {
                div().h(px(self.terminal_height)).flex_none()
            } else {
                div().flex_1().min_h_0()
            };
            height.child(self.terminal.clone())
        });
        let both = sheet_open && terminal_open;
        Self::pane(
            Pane::Column,
            width,
            PANE_GAP,
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(sheet)
                .when(both, |column| {
                    column.child(Self::edge(Pane::Terminal, self.terminal_height, cx))
                })
                .children(terminal),
            cx,
        )
        .top(px(PANE_GAP))
        .bottom(px(PANE_GAP))
    }

    /// Moves the card and the column toward whether they should show, and says how far in each is now.
    fn pane_motion(&mut self, window: &mut Window) -> (f32, f32) {
        let card = self.current().is_some() && self.card_shown(&self.changes());
        if self.current().is_none() {
            // The card belongs to a thread; leaving the thread leaves its card behind rather than sliding it out.
            self.card_motion = motion::Presence::new(false);
        }
        self.card_motion.follow(card);
        let column = self.sheet_open || self.terminal_open;
        if column {
            self.column_held = (self.sheet_open, self.terminal_open);
        }
        self.column_motion.follow(column);
        (
            self.card_motion.amount(window),
            self.column_motion.amount(window),
        )
    }

    /// The screen's content with the panes at its right, `(card, column)` of the way in. The content keeps its place
    /// and narrows from the right as a pane opens, while that leaves enough room to read in; past that the pane covers
    /// it instead.
    fn with_panes(
        &self,
        content: AnyElement,
        (card, column): (f32, f32),
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let changes = self.changes();
        let panel = f32::from(panel_size(window, self.sidebar_open).width);
        let wanted = if self.column_held.0 {
            (self.column_width, sheet::NARROWEST)
        } else {
            (self.terminal_width, terminal_panel::NARROWEST)
        };
        let full = self.sheet_full && self.column_held.0;
        let column_width = column_width(panel, wanted, full);
        let covered = ((column_width + PANE_GAP * 2.) * column).max((self.card_width + 24.) * card);
        let (left, right) = content_insets(panel, widest(self.place()), covered);
        div()
            .relative()
            .size_full()
            .child(div().size_full().pl(px(left)).pr(px(right)).child(content))
            .when(card > 0., |content| {
                content.child(slide(12., card, self.card(&changes, cx)))
            })
            .when(column > 0., |content| {
                content.child(slide(
                    PANE_GAP,
                    column,
                    self.column(column_width, self.column_held, cx),
                ))
            })
            .into_any_element()
    }

    fn card(&self, changes: &[&'static crate::diff::Diff], cx: &Context<Self>) -> Div {
        let weak = cx.weak_entity();
        let open = cx.weak_entity();
        let actions = session::Actions {
            open: Rc::new(move |path, _, cx| {
                open.update(cx, |shell, cx| shell.open_file(path, cx)).ok();
            }),
            view_code: Self::action(cx, |shell, _, _| shell.sheet_open = true),
            toggle: Rc::new(move |section, _, cx| {
                weak.update(cx, |shell, cx| {
                    shell.toggle_section(section);
                    cx.notify();
                })
                .ok();
            }),
        };
        Self::pane(
            Pane::Card,
            self.card_width,
            12.,
            session::card(
                &session::Contents {
                    changes,
                    context_used: composer::SAMPLE_CONTEXT_USED,
                    hidden: &self.hidden,
                    environment: self.environment.clone(),
                },
                &actions,
            ),
            cx,
        )
        .top(px(12.))
    }

    /// Goes to `place` in the open tab, or to the tab that already shows that thread.
    fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if place == Place::PullRequests {
            self.pulls.update(cx, PullsPage::opened);
        }
        if let Some(index) = self.tabs.iter().position(|tab| tab.place() == place) {
            self.active = index;
        } else {
            self.tabs[self.active].go(place);
        }
        self.arrive(window, cx);
    }

    /// Settles the screen after the tab or its place changed: the card goes back to following the thread, and the
    /// keyboard goes to the input on screen.
    fn arrive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session_open = None;
        self.thread_menu = None;
        if let Some(view) = &self.view
            && matches!(view, View::Diff { .. })
        {
            self.view = None;
        }
        self.transcript.scroll_to_bottom();
        let input = self.input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Shows a pull request where `opening` says. A new tab is never opened for one a tab shows already: the list
    /// dims those, and dropping one on the tab bar goes to its tab. A page read for another project folder is read again
    /// for this one.
    fn open_pull(
        &mut self,
        pull: PullRequest,
        opening: Opening,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = Place::PullRequest(pull.number);
        let index = self
            .pull_pages
            .iter()
            .position(|page| page.read(cx).pull().number == pull.number);
        let current =
            index.filter(|&index| self.pull_pages[index].read(cx).folder() == self.project);
        if current.is_none() {
            let (folder, style) = (self.project.clone(), self.code_style.clone());
            let page = cx.new(|cx| PullPage::new(folder, pull, style, window, cx));
            match index {
                Some(index) => self.pull_pages[index] = page,
                None => self.pull_pages.push(page),
            }
        }
        match open_in_tabs(&mut self.tabs, &mut self.active, place, opening) {
            Screen::Changed => self.arrive(window, cx),
            Screen::Same => cx.notify(),
        }
    }

    /// Lets the pull request list dim the pull requests the tabs show.
    fn sync_pulls_in_tabs(&self, cx: &mut Context<Self>) {
        let numbers = self
            .tabs
            .iter()
            .filter_map(|tab| match tab.place() {
                Place::PullRequest(number) => Some(number),
                _ => None,
            })
            .collect();
        self.pulls
            .update(cx, |page, cx| page.set_in_tabs(numbers, cx));
    }

    fn pull_page(&self, number: u32, cx: &App) -> Option<&Entity<PullPage>> {
        self.pull_pages
            .iter()
            .find(|page| page.read(cx).pull().number == number)
    }

    fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go(Place::Home, window, cx);
    }

    fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.push(Tab::new(Place::Home));
        self.active = self.tabs.len() - 1;
        self.arrive(window, cx);
    }

    /// Closes a tab. The last tab is never closed; it goes home instead.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            self.tabs[0] = Tab::new(Place::Home);
        } else if index < self.tabs.len() {
            self.tabs.remove(index);
            if self.active >= index && self.active > 0 {
                self.active -= 1;
            }
        }
        self.arrive(window, cx);
    }

    fn on_tab(&mut self, index: usize, act: TabAct, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            TabAct::Select => {
                self.active = index.min(self.tabs.len() - 1);
                self.arrive(window, cx);
            }
            TabAct::Close => self.close_tab(index, window, cx),
        }
    }

    fn side(&mut self, act: SideAct, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            SideAct::NewThread => self.new_thread(window, cx),
            SideAct::Search => self.open_palette(window, cx),
            SideAct::Go(place) => self.go(place, window, cx),
            SideAct::Menu(id) => {
                self.thread_menu = if self.thread_menu == Some(id) {
                    None
                } else {
                    Some(id)
                };
            }
            SideAct::CloseMenu => self.thread_menu = None,
            SideAct::Pin(id) => {
                self.thread_menu = None;
                if let Some(thread) = self.thread_mut(id) {
                    thread.pinned = !thread.pinned;
                }
            }
            SideAct::Rename(id) => self.start_rename(id, window, cx),
            SideAct::Delete(id) => self.delete(id, window, cx),
        }
        cx.notify();
    }

    fn start_rename(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.thread_menu = None;
        let Some(title) = self.thread(id).map(|thread| thread.title.clone()) else {
            return;
        };
        let name = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .submit_on_enter(true);
            state.set_editor_style(composer::editor_style());
            state.set_value(title, window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
            state
        });
        cx.subscribe_in(&name, window, |shell, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                shell.finish_rename(true, window, cx);
            }
        })
        .detach();
        self.renaming = Some((id, name));
    }

    /// Ends a rename, keeping the new name when `keep` is set and it is not blank. Ended from its box, the keyboard
    /// goes back to the input on screen; ended by a click elsewhere, it stays where the click put it.
    fn finish_rename(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name)) = self.renaming.take() else {
            return;
        };
        let title = name.read(cx).value().trim().to_owned();
        if keep
            && !title.is_empty()
            && let Some(thread) = self.thread_mut(id)
        {
            thread.title = title.into();
        }
        if name.focus_handle(cx).is_focused(window) {
            let input = self.input().clone();
            input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn delete(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.thread_menu = None;
        self.threads.retain(|thread| thread.id != id);
        for tab in &mut self.tabs {
            tab.forget(id);
        }
        self.arrive(window, cx);
    }

    /// Closes the palette and gives the keyboard back to the input on screen.
    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        let input = self.input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            self.close_palette(window, cx);
            return;
        }
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Search threads, files and actions");
            state.set_editor_style(composer::editor_style());
            state.focus(window, cx);
            state
        });
        cx.subscribe_in(&input, window, |shell, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(palette) = shell.palette.as_mut()
            {
                palette.select(0);
                cx.notify();
            }
        })
        .detach();
        self.palette = Some(Palette::new(input));
        if self.files.is_none() {
            let root = self.project.clone();
            cx.spawn(async move |shell, cx| {
                let files = cx
                    .background_executor()
                    .spawn(async move {
                        search::walk(&root)
                            .into_iter()
                            .map(SharedString::from)
                            .collect()
                    })
                    .await;
                shell
                    .update(cx, |shell, cx| {
                        shell.files = Some(files);
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Everything the palette can find: actions, then threads, then the project's files.
    fn commands(&self) -> Vec<Command> {
        let action = |icon, label: &'static str, run| Command {
            mark: Mark::Icon(icon),
            label: label.into(),
            note: keys::label(label).into(),
            run,
        };
        let mut commands = vec![
            action(crate::assets::Icon::PEN, "New thread", Run::NewThread),
            action(crate::assets::Icon::PLUS, "New tab", Run::NewTab),
            action(
                crate::assets::Icon::TERMINAL,
                "Show or hide the terminal",
                Run::ToggleTerminal,
            ),
            action(
                crate::assets::Icon::PANEL_LEFT,
                "Show or hide the sidebar",
                Run::ToggleSidebar,
            ),
            action(
                crate::assets::Icon::DETAILS,
                "Show or hide the session card",
                Run::ToggleDetails,
            ),
            action(crate::assets::Icon::FILE, "View code", Run::ViewCode),
            action(
                crate::assets::Icon::BRANCH,
                "Review and commit changes",
                Run::ViewChanges,
            ),
            action(crate::assets::Icon::SETTINGS, "Settings", Run::Settings),
        ];
        commands.extend(self.threads.iter().map(|thread| Command {
            mark: Mark::Provider(thread.model.subscription),
            label: thread.title.clone(),
            note: thread.when.into(),
            run: Run::Thread(thread.id),
        }));
        commands.extend(self.files.iter().flatten().map(|path| {
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
            Command {
                mark: Mark::File,
                label: name.to_owned().into(),
                note: folder.to_owned().into(),
                run: Run::File(path.clone()),
            }
        }));
        commands
    }

    fn found(&self, cx: &Context<Self>) -> Vec<Command> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let query = palette.input.read(cx).value().to_string();
        let mut found = palette::filter(self.commands(), &query);
        // With nothing typed, files would crowd out the actions and threads.
        if query.trim().is_empty() {
            found.retain(|command| !matches!(command.run, Run::File(_)));
        }
        found
    }

    /// Takes the keys that steer the palette or end a rename before the focused input's own bindings see them.
    fn intercept(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        if self.plan_key(keystroke, window, cx) || keystroke.modifiers.modified() {
            return;
        }
        let key = keystroke.key.as_str();
        if self.palette.is_some() && matches!(key, "up" | "down" | "enter" | "escape") {
            self.palette_key(key, window, cx);
        } else if self.renaming.is_some() && key == "escape" {
            self.finish_rename(false, window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Shift+Tab in the composer turns plan mode on or off, as in Claude Code. The composer's own Shift+Tab would
    /// outdent, which a message has no use for. Says whether it took the key.
    fn plan_key(&mut self, keystroke: &Keystroke, window: &Window, cx: &mut Context<Self>) -> bool {
        let modifiers = keystroke.modifiers;
        let shift_tab = keystroke.key == "tab"
            && modifiers.shift
            && !(modifiers.control || modifiers.alt || modifiers.platform);
        let in_composer = !matches!(
            self.place(),
            Place::Settings | Place::PullRequests | Place::PullRequest(_)
        ) && self.input().read(cx).focus_handle(cx).is_focused(window);
        if !(shift_tab && in_composer) {
            return false;
        }
        let plan = self.current().map_or(self.plan, |thread| thread.plan);
        self.set_plan(!plan);
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn palette_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.found(cx);
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        match key {
            "down" => palette.select((palette.selected() + 1).min(found.len().saturating_sub(1))),
            "up" => palette.select(palette.selected().saturating_sub(1)),
            "enter" => {
                let selected = palette.selected();
                if let Some(command) = found.get(selected) {
                    self.run(command.run.clone(), window, cx);
                }
            }
            _ => self.close_palette(window, cx),
        }
    }

    fn run(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match run {
            Run::NewThread => self.new_thread(window, cx),
            Run::NewTab => self.new_tab(window, cx),
            Run::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            Run::ToggleTerminal => self.toggle_terminal(window, cx),
            Run::ToggleDetails => self.toggle_card(),
            Run::ViewCode => self.sheet_open = true,
            Run::ViewChanges => self.show_changes(),
            Run::Settings => self.go(Place::Settings, window, cx),
            Run::Thread(id) => self.go(Place::Thread(id), window, cx),
            Run::File(path) => self.open_file(path, cx),
        }
        cx.notify();
    }

    /// Places the wallpaper over the whole window, with its subject looking out above the composer in the panel.
    fn picture(&mut self, window: &mut Window) -> Option<Picture> {
        let stir = Stir::of(&self.threads);
        let wallpaper = self.wallpaper.as_mut()?;
        let panel = panel_size(window, self.sidebar_open);
        let beside = if self.sidebar_open {
            sidebar::WIDTH
        } else {
            0.
        };
        let focus = wallpaper_focus(panel) + point(px(beside), px(title_bar::HEIGHT));
        let placed = wallpaper.placement(window.viewport_size(), focus);
        // Snapped to whole screen pixels, so the dither's dots land on the screen's own pixels.
        let scale = window.scale_factor();
        let snap = |length: Pixels| (f32::from(length) * scale).round();
        let pixels = size(
            snap(placed.size.width) as u32,
            snap(placed.size.height) as u32,
        );
        Some(Picture {
            stir,
            fade: f32::from(self.wallpaper_look.fade) / 100.,
            image: wallpaper.image_at(pixels, self.wallpaper_look, window),
            bounds: Bounds::new(
                point(
                    px(snap(placed.origin.x) / scale),
                    px(snap(placed.origin.y) / scale),
                ),
                size(
                    px(pixels.width as f32 / scale),
                    px(pixels.height as f32 / scale),
                ),
            ),
        })
    }

    /// The composer's controls for what is on screen.
    fn controls(&self, window: &Window, cx: &Context<Self>) -> Controls {
        let input = self.input();
        let working = self.current().is_some_and(Thread::is_busy);
        let attachments = self
            .attachments
            .iter()
            .enumerate()
            .map(|(index, reference)| {
                attachment(
                    attached::label(reference),
                    index,
                    Self::action(cx, move |shell, _, _| {
                        if index < shell.attachments.len() {
                            shell.attachments.remove(index);
                        }
                    }),
                )
            })
            .collect();
        let send = cx.weak_entity();
        Controls {
            state: State {
                has_text: !input.read(cx).value().trim().is_empty() || !self.attachments.is_empty(),
                focused: input.focus_handle(cx).is_focused(window),
                working,
            },
            send: Rc::new(move |window: &mut Window, cx: &mut gpui::App| {
                send.update(cx, |shell, cx| shell.send(window, cx)).ok();
            }) as SendAction,
            stop: Self::action(cx, |shell, _, cx| shell.stop(cx)),
            attach: Self::action(cx, |shell, _, cx| shell.attach(cx)),
            picker: self.picker.clone(),
            access: self.access_picker.clone(),
            attachments,
            drop: {
                let shell = cx.weak_entity();
                Rc::new(
                    move |paths: &gpui::ExternalPaths, _: &mut Window, cx: &mut gpui::App| {
                        shell
                            .update(cx, |shell, cx| shell.take_paths(paths.paths(), cx))
                            .ok();
                    },
                )
            },
            paste: {
                let shell = cx.weak_entity();
                Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                    shell
                        .update(cx, |shell, cx| shell.paste_files(cx))
                        .unwrap_or(false)
                })
            },
        }
    }

    /// What waits above the reply capsule: the message being edited, or the messages queued behind the agent.
    fn waiting(&self, thread: &Thread, cx: &Context<Self>) -> Option<AnyElement> {
        if thread.editing.is_some() {
            return Some(
                strip()
                    .child(crate::assets::Icon::PEN.render(13., theme::text_muted()))
                    .child(
                        div()
                            .flex_1()
                            .child("Editing a message. Sending replaces it and what came after."),
                    )
                    .child(strip_button("cancel-edit", "Cancel").on_click(cx.listener(
                        |shell, _, window, cx| {
                            shell.cancel_edit(window, cx);
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        if thread.queued.is_empty() {
            return None;
        }
        let rows = thread.queued.iter().enumerate().map(|(index, (text, _))| {
            strip()
                .child(crate::assets::Icon::CORNER.render(13., theme::text_muted()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::text_soft())
                        .child(text.clone()),
                )
                .child(
                    strip_button(("send-now", index), "Send now")
                        .on_click(cx.listener(move |shell, _, _, cx| shell.send_now(index, cx))),
                )
                .child(
                    strip_button(("unqueue", index), "")
                        .child(crate::assets::Icon::X.render(11., theme::text_muted()))
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            if let Some(thread) = shell.current_mut()
                                && index < thread.queued.len()
                            {
                                thread.queued.remove(index);
                            }
                            cx.notify();
                        })),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(rows)
                .into_any_element(),
        )
    }

    fn on_act(cx: &Context<Self>) -> OnAct {
        let shell = cx.weak_entity();
        Rc::new(move |entry, act, window, cx| {
            shell
                .update(cx, |shell, cx| shell.act(entry, act, window, cx))
                .ok();
        })
    }

    /// The main panel's content for the place on screen.
    fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match self.place() {
            Place::Home => home(
                &self.message,
                self.controls(window, cx),
                self.environment.clone(),
                f32::from(self.wallpaper_look.dim) / 100.,
            )
            .into_any_element(),
            Place::Settings => {
                let weak = cx.weak_entity();
                let names = self.terminal.read(cx).shell_names();
                settings_page(
                    Settings {
                        model: self.model,
                        effort: self.effort,
                        colors: self.effort_colors,
                        color_slot: self.color_slot,
                        color_hex: self.color_hex.clone(),
                        agent_colors: self.agent_colors,
                        agent_hex: self.agent_hex.clone(),
                        access: self.access,
                        plan: self.plan,
                        wallpaper: self.wallpaper_path.as_deref().map(file_name),
                        wallpaper_look: self.wallpaper_look,
                        shells: names,
                        shell: self.terminal.read(cx).default_shell(),
                        scroll: self.settings_scroll.clone(),
                        themes: ThemeSettings {
                            themes: self.themes.clone(),
                            choice: self.theme_choice.clone(),
                            showing: self.theme_choice.appearance(self.system_appearance),
                            open: self.theme_menu_open,
                            scroll: self.theme_list_scroll.clone(),
                        },
                    },
                    Rc::new(move |change, window, cx| {
                        weak.update(cx, |shell, cx| shell.change_setting(change, window, cx))
                            .ok();
                    }),
                )
                .into_any_element()
            }
            // Cached, so the window's other motion (a working thread's spinner) does not lay these out again each
            // frame. They draw again when they change.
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
                let act = Self::on_act(cx);
                let scope = Scope {
                    style: &self.code_style,
                    act: &act,
                    copied: self.copied.as_ref(),
                    agent_color: self.agent_colors.rgb(current.model.maker),
                    code: InlineCode::Tinted,
                    text_size: crate::markdown::TEXT_SIZE,
                };
                let composer = reply_composer(
                    &self.reply,
                    self.controls(window, cx),
                    self.waiting(current, cx),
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

    /// A tab's title and the mark beside it.
    fn label(&self, place: Place, cx: &App) -> (SharedString, TabMark) {
        match place {
            Place::Home => (
                "New thread".into(),
                TabMark::Provider(self.model.subscription),
            ),
            Place::Settings => ("Settings".into(), TabMark::Settings),
            Place::PullRequests => ("Pull requests".into(), TabMark::PullRequests),
            Place::PullRequest(number) => (
                self.pull_page(number, cx).map_or_else(
                    || format!("#{number}").into(),
                    |page| format!("#{number} {}", page.read(cx).pull().title).into(),
                ),
                TabMark::PullRequests,
            ),
            Place::Thread(id) => match self.thread(id) {
                Some(thread) if thread.is_working() => (
                    thread.title.clone(),
                    TabMark::Working(thread.model.subscription),
                ),
                Some(thread) if thread.needs_you() => (
                    thread.title.clone(),
                    TabMark::NeedsYou(thread.model.subscription),
                ),
                Some(thread) => (
                    thread.title.clone(),
                    TabMark::Provider(thread.model.subscription),
                ),
                None => (
                    "New thread".into(),
                    TabMark::Provider(self.model.subscription),
                ),
            },
        }
    }

    /// The title bar, `over_picture` when the wallpaper runs under it.
    fn bar(&self, over_picture: bool, full_screen: bool, cx: &Context<Self>) -> Bar {
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let (title, mark) = self.label(tab.place(), cx);
                TabLabel {
                    title,
                    mark,
                    active: index == self.active,
                }
            })
            .collect();
        let shell = cx.weak_entity();
        let tab = &self.tabs[self.active];
        Bar {
            over_picture,
            full_screen,
            tabs,
            on_tab: Rc::new(move |index, act, window, cx| {
                shell
                    .update(cx, |shell, cx| shell.on_tab(index, act, window, cx))
                    .ok();
            }),
            new_tab: Self::action(cx, Self::new_tab),
            back: tab.can_go_back().then(|| {
                Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].back();
                    shell.arrive(window, cx);
                })
            }),
            forward: tab.can_go_forward().then(|| {
                Self::action(cx, |shell, window, cx| {
                    shell.tabs[shell.active].forward();
                    shell.arrive(window, cx);
                })
            }),
            sidebar: (
                self.sidebar_open,
                Self::action(cx, |shell, _, _| shell.sidebar_open = !shell.sidebar_open),
            ),
            session: self.current().is_some().then(|| {
                (
                    self.card_shown(&self.changes()),
                    Self::action(cx, |shell, _, _| shell.toggle_card()),
                )
            }),
            terminal: (self.terminal_open, Self::action(cx, Self::toggle_terminal)),
            usage: self.usage.clone(),
            drop_pull: cx.has_active_drag().then(|| {
                let shell = cx.weak_entity();
                let drop: DropPull = Rc::new(move |DraggedPull(pull), window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            shell.open_pull(pull.clone(), Opening::InFront, window, cx);
                        })
                        .ok();
                });
                drop
            }),
        }
    }

    fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement {
        let current = self.current().map(|thread| thread.id);
        let rows = self
            .threads
            .iter()
            .map(|thread| Row {
                id: thread.id,
                title: thread.title.clone(),
                when: thread.when,
                working: thread.is_working(),
                color: self.agent_colors.rgb(thread.model.maker),
                needs_you: thread.needs_you(),
                pinned: thread.pinned,
                current: current == Some(thread.id),
            })
            .collect();
        let shell = cx.weak_entity();
        sidebar(
            sidebar::Contents {
                rows,
                menu: self.thread_menu,
                renaming: self.renaming.as_ref().map(|(id, input)| (*id, input)),
                project: file_name(&self.project),
                scroll: &self.sidebar_scroll,
                engine: match (&self.engine, self.engine_looked) {
                    (Some(_), _) => EngineLink::On,
                    (None, false) => EngineLink::Looking,
                    (None, true) => EngineLink::Off,
                },
            },
            Rc::new(move |act, window, cx| {
                shell
                    .update(cx, |shell, cx| shell.side(act, window, cx))
                    .ok();
            }),
        )
    }

    /// Tells the pickers what is on screen, so they show the thread's choices or the new thread's.
    fn sync_pickers(&mut self, cx: &mut Context<Self>) {
        let (model, effort, access, plan) = match self.current() {
            Some(thread) => (thread.model, thread.effort, thread.access, thread.plan),
            None => (self.model, self.effort, self.access, self.plan),
        };
        let compact = self.current().is_some();
        let colors = self.effort_colors;
        self.picker.update(cx, |picker, _| {
            picker.current = (model, effort);
            picker.colors = colors;
            picker.opens_down = !compact;
        });
        self.access_picker.update(cx, |picker, _| {
            picker.current = access;
            picker.plan = plan;
            picker.compact = compact;
        });
        self.environment
            .update(cx, |environment, _| environment.in_card = compact);
    }

    /// What the settings file should hold now.
    fn snapshot(&self, cx: &gpui::App) -> Saved {
        let terminal = self.terminal.read(cx);
        Saved {
            model: self.model,
            effort: self.effort,
            access: self.access,
            plan: self.plan,
            colors: self.effort_colors,
            agent_colors: self.agent_colors,
            favorites: self.picker.read(cx).favorites.clone(),
            wallpaper: self.wallpaper_path.clone(),
            wallpaper_look: self.wallpaper_look,
            shell: terminal
                .shell_names()
                .get(terminal.default_shell())
                .map(|name| (*name).to_owned()),
            theme: self.theme_choice.clone(),
            window: self.window_place,
            layout: Layout {
                sidebar_open: self.sidebar_open,
                card_width: self.card_width,
                column_width: self.column_width,
                terminal_width: self.terminal_width,
                terminal_height: self.terminal_height,
            },
        }
    }

    /// Colors the window in the chosen theme for the appearance in use.
    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let appearance = self.theme_choice.appearance(self.system_appearance);
        let name = self.theme_choice.name(appearance);
        theme::set(
            themes::find(&self.themes, name, appearance).palette,
            self.theme_choice.glass,
        );
        self.code_style = zed::code_style(appearance);
        self.terminal
            .update(cx, |terminal, _| terminal.set_style(&self.code_style));
        for page in &self.pull_pages {
            page.update(cx, |page, _| page.set_style(&self.code_style));
        }
        cx.refresh_windows();
    }

    /// Reads the desktop picture off the window's thread, then recolors the window so clear glass tints only as much
    /// as that picture needs.
    fn read_desktop(&mut self, cx: &mut Context<Self>) {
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

    /// Writes the settings once they have stayed the same for a moment after a change.
    fn remember(&mut self, cx: &mut Context<Self>) {
        const SETTLE: Duration = Duration::from_millis(400);
        let snapshot = self.snapshot(cx);
        let Some(path) = self.settings.clone().filter(|_| snapshot != self.saved) else {
            return;
        };
        self.saved = snapshot.clone();
        let timer = cx.background_executor().timer(SETTLE);
        self.saving = Some(cx.background_spawn(async move {
            timer.await;
            if let Err(error) = saved::store(&path, &snapshot) {
                eprintln!("kratos: settings not saved to {}: {error}", path.display());
            }
        }));
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" || !self.sheet_open {
            return;
        }
        if self.sheet_full {
            self.sheet_full = false;
        } else {
            self.sheet_open = false;
        }
        cx.notify();
    }
}

impl Focusable for Shell {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let backdrop = theme::backdrop();
        if self.backdrop != Some(backdrop) {
            window.set_background_appearance(backdrop);
            self.backdrop = Some(backdrop);
        }
        self.sync_pickers(cx);
        self.sync_pulls_in_tabs(cx);
        self.remember(cx);
        self.watch_git(cx);
        // At home the wallpaper fills the whole window, under the title bar and the panel; elsewhere the panel is the
        // same frosted glass as the sidebar.
        let at_home = self.place() == Place::Home;
        let picture = if at_home { self.picture(window) } else { None };
        let pictured = picture.is_some();
        self.sidebar_motion.follow(self.sidebar_open);
        let sidebar = self.sidebar_motion.amount(window);
        // Each screen fades in and rises a little into place when the tab goes to it.
        let content = div()
            .relative()
            .size_full()
            .child(self.content(window, cx))
            .with_animation(
                SharedString::from(format!("screen-{}-{:?}", self.active, self.place())),
                motion::appear(motion::ENTER),
                |screen, shown| {
                    screen
                        .opacity(shown)
                        .top(px(motion::ENTER_RISE * (1. - shown)))
                },
            )
            .into_any_element();
        let panes = self.pane_motion(window);
        let content = self.with_panes(content, panes, window, cx);
        let palette = self.palette.as_ref().map(|palette| {
            let weak = cx.weak_entity();
            let close = cx.weak_entity();
            palette::render(
                palette,
                &self.found(cx),
                Rc::new(move |run, window, cx| {
                    weak.update(cx, |shell, cx| shell.run(run, window, cx)).ok();
                }),
                Rc::new(move |window, cx| {
                    close
                        .update(cx, |shell, cx| shell.close_palette(window, cx))
                        .ok();
                }),
            )
        });
        div()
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
            .on_action(
                cx.listener(|shell, _: &keys::NewThread, window, cx| shell.new_thread(window, cx)),
            )
            .on_action(|_: &keys::FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &keys::FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(|_: &keys::ToggleFullscreen, window, _| window.toggle_fullscreen())
            .on_action(cx.listener(|shell, _: &keys::NewTab, window, cx| shell.new_tab(window, cx)))
            .on_action(cx.listener(|shell, _: &keys::CloseTab, window, cx| {
                shell.close_tab(shell.active, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::OpenPalette, window, cx| {
                shell.open_palette(window, cx)
            }))
            .on_action(cx.listener(|shell, _: &keys::ToggleSidebar, _, cx| {
                shell.sidebar_open = !shell.sidebar_open;
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::ToggleTerminal, window, cx| {
                shell.toggle_terminal(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::ViewChanges, _, cx| {
                shell.show_changes();
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::ToggleDetails, _, cx| {
                shell.toggle_card();
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &keys::GoBack, window, cx| {
                shell.tabs[shell.active].back();
                shell.arrive(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::GoForward, window, cx| {
                shell.tabs[shell.active].forward();
                shell.arrive(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &keys::OpenSettings, window, cx| {
                shell.go(Place::Settings, window, cx);
            }))
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, _, cx| shell.on_key(event, cx)))
            // A pane's edge, once pressed, follows the pointer anywhere in the window until the button is let go.
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                if shell.resizing.is_some() {
                    shell.resize(event.position, window);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _: &MouseUpEvent, _, _| shell.resizing = None),
            )
            .children(picture.map(Picture::element))
            .when(sidebar > 0., |shell| shell.child(rail(pictured, sidebar)))
            .child(title_bar(self.bar(pictured, window.is_fullscreen(), cx)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar > 0., |row| {
                        // Slides out from under the window's left edge as its room opens.
                        row.child(
                            div()
                                .w(px(sidebar::WIDTH * sidebar))
                                .flex_none()
                                .flex()
                                .overflow_hidden()
                                .opacity(sidebar)
                                .child(
                                    div()
                                        .ml(px(-sidebar::WIDTH * (1. - sidebar)))
                                        .flex()
                                        .child(self.sidebar(cx)),
                                ),
                        )
                    })
                    .child(main_panel(pictured, content)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(title_bar::HEIGHT + 10.))
                    .right(px(10.))
                    .child(self.updates.clone()),
            )
            .children(palette)
    }
}

/// Adds a message to a thread and starts the agent's answer, or queues it while the agent is busy. A message being
/// edited replaces the old one and everything after it.
/// Puts your message in `thread`, or in its queue while its agent works. Says whether the message is due to go to the
/// engine now, for a `live` thread the engine runs.
fn send_in(thread: &mut Thread, text: SharedString, files: Vec<SharedString>, live: bool) -> bool {
    if let Some(at) = thread.editing.take() {
        thread.entries.truncate(at);
    } else if thread.is_busy() {
        thread.queued.push((text, files));
        return false;
    }
    thread.when = "now";
    thread.entries.push(Entry::You { text, files });
    let turn = if live {
        Turn::live()
    } else {
        thread.turn(agent::SAMPLE)
    };
    thread.entries.push(Entry::Agent(turn));
    live
}

fn file_name(path: &std::path::Path) -> SharedString {
    path.file_name()
        .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy())
        .into_owned()
        .into()
}

/// A row above the reply capsule.
fn strip() -> Div {
    div()
        .h(px(34.))
        .pl(px(12.))
        .pr(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(theme::surface(0.85))
        .text_size(px(12.5))
        .text_color(theme::text_muted())
}

fn strip_button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(9.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .text_color(theme::text_soft())
        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

/// A message input: its rows, its placeholder, the composers' colors, and Enter to send (Shift+Enter starts a new
/// line). Its changes, focus and Enter reach the shell.
fn input(
    rows: (usize, usize),
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Entity<TextareaState> {
    let input = cx.new(|cx| {
        let mut state = TextareaState::new(window, cx)
            .auto_grow(rows.0, rows.1)
            .placeholder(placeholder)
            .submit_on_enter(true);
        state.set_editor_style(composer::editor_style());
        state
    });
    // Send lights up with a message and the edge brightens with focus, so those changes redraw the window.
    cx.subscribe_in(
        &input,
        window,
        |shell, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => shell.send(window, cx),
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            InputEvent::PressEnter { .. } => {}
        },
    )
    .detach();
    input
}

impl Picture {
    fn element(self) -> impl IntoElement {
        div()
            .absolute()
            .size_full()
            .bg(theme::backing())
            .child(
                img(ImageSource::Render(self.image.clone()))
                    .absolute()
                    .left(self.bounds.origin.x)
                    .top(self.bounds.origin.y)
                    .w(self.bounds.size.width)
                    .h(self.bounds.size.height),
            )
            .children(self.stir.element(self.image, self.bounds))
            .child(bottom_fade(self.fade))
    }
}

/// The wallpaper fades into the window's color over the panel's lower part, so the composer at its foot sits on a
/// quiet ground whatever the picture.
fn bottom_fade(share: f32) -> impl IntoElement {
    let ground = theme::current().background;
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(gpui::relative(share))
        .bg(gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(theme::with_alpha(ground, 0.), 0.),
            gpui::linear_color_stop(theme::with_alpha(ground, 0.9), 1.),
        ))
}

/// A pane `shown` of the way in (0 to 1): it fades as it slides between its place, `right` pixels from the panel's
/// edge, and a little further right.
fn slide(right: f32, shown: f32, pane: Div) -> Div {
    pane.opacity(shown).right(px(right - 24. * (1. - shown)))
}

/// Whether opening something changed what is on screen.
#[derive(Debug, PartialEq, Eq)]
enum Screen {
    Changed,
    Same,
}

/// Shows `place` in `tabs` as `opening` asks, where `active` is the tab in front.
fn open_in_tabs(tabs: &mut Vec<Tab>, active: &mut usize, place: Place, opening: Opening) -> Screen {
    let shown = tabs.iter().position(|tab| tab.place() == place);
    match (opening, shown) {
        (Opening::Here, _) => tabs[*active].go(place),
        (Opening::Behind, Some(_)) => return Screen::Same,
        (Opening::Behind, None) => {
            tabs.push(Tab::new(place));
            return Screen::Same;
        }
        (Opening::InFront, Some(index)) => *active = index,
        (Opening::InFront, None) => {
            tabs.push(Tab::new(place));
            *active = tabs.len() - 1;
        }
    }
    Screen::Changed
}

/// The room the conversation is the widest it reads at, its column and the space around it.
const CONVERSATION: f32 = 768.;

/// The widest the screen at `place` reads at. The pull request pages fill the panel: their tables, diffs and side
/// columns use all the room there is.
fn widest(place: Place) -> f32 {
    match place {
        Place::PullRequests | Place::PullRequest(_) => f32::INFINITY,
        Place::Home | Place::Settings | Place::Thread(_) => CONVERSATION,
    }
}

/// How far in from the panel's left and right a screen at most `widest` wide sits when panes cover `covered` pixels
/// of the panel's right side. The screen stays where it would be with no pane, and narrows from the right as the pane
/// grows, down to the narrowest it reads at; then it moves left. When even that does not fit, the pane covers the
/// screen instead, and it stays centered under it.
fn content_insets(panel: f32, widest: f32, covered: f32) -> (f32, f32) {
    let natural = ((panel - widest) / 2.).max(0.);
    if panel - covered < READABLE {
        return (natural, natural);
    }
    let right = covered.max(natural);
    (natural.min(panel - right - READABLE).max(0.), right)
}

/// How wide the right-hand column is in a panel `panel` wide: `wanted` while it fits beside the conversation, and the
/// whole panel when it doesn't or when the sheet is `full` screen, so the conversation never shows cut off at its edge.
fn column_width(panel: f32, (wanted, narrowest): (f32, f32), full: bool) -> f32 {
    let beside = wanted.min(panel - READABLE - PANE_GAP * 2.);
    if full || beside < narrowest {
        panel - PANE_GAP * 2.
    } else {
        beside
    }
}

/// The sidebar's tint, `shown` of the way in. Over the wallpaper it runs the window's full height, under the title
/// bar too, and thins a little toward its right edge so the picture meets it softly.
fn rail(pictured: bool, shown: f32) -> impl IntoElement {
    let tint = if pictured && theme::blurs() {
        theme::chrome_glass()
    } else {
        theme::rail()
    };
    let top = if pictured { 0. } else { title_bar::HEIGHT };
    div()
        .absolute()
        .top(px(top))
        .bottom_0()
        .left_0()
        .w(px(sidebar::WIDTH * shown))
        .bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(tint, 0.),
            gpui::linear_color_stop(theme::with_alpha(tint, tint.a * RAIL_EDGE), 1.),
        ))
        .when(pictured, |rail| {
            rail.border_r_1().border_color(theme::ink(0.06 * shown))
        })
}

/// The main panel, which fills the window beside the sidebar and under the title bar. At home it has no fill of its
/// own, so the wallpaper under the whole window shows through it.
fn main_panel(home: bool, content: AnyElement) -> impl IntoElement {
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .when(!home, |panel| panel.bg(theme::glass()))
        .overflow_hidden()
        .child(div().absolute().size_full().child(content))
}

/// The main panel's size, from the window's: what the title bar and the sidebar leave.
fn panel_size(window: &Window, sidebar_open: bool) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let beside = if sidebar_open { sidebar::WIDTH } else { 0. };
    size(
        viewport.width - px(beside),
        viewport.height - px(title_bar::HEIGHT),
    )
}

fn appearance_of(appearance: gpui::WindowAppearance) -> theme::Appearance {
    match appearance {
        gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight => {
            theme::Appearance::Light
        }
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => {
            theme::Appearance::Dark
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(tabs: &[Tab]) -> Vec<Place> {
        tabs.iter().map(Tab::place).collect()
    }

    #[test]
    fn a_plain_click_opens_the_pull_request_in_the_tab_in_front_and_back_returns_to_the_list() {
        let mut tabs = vec![Tab::new(Place::Home), Tab::new(Place::PullRequests)];
        let mut active = 1;
        let screen = open_in_tabs(&mut tabs, &mut active, Place::PullRequest(7), Opening::Here);
        assert_eq!(screen, Screen::Changed);
        assert_eq!(
            (places(&tabs), active),
            (vec![Place::Home, Place::PullRequest(7)], 1)
        );
        tabs[1].back();
        assert_eq!(tabs[1].place(), Place::PullRequests);
    }

    #[test]
    fn opening_behind_adds_one_tab_per_pull_request_and_keeps_the_list_in_front() {
        let mut tabs = vec![Tab::new(Place::PullRequests)];
        let mut active = 0;
        for number in [3, 4, 3] {
            let screen = open_in_tabs(
                &mut tabs,
                &mut active,
                Place::PullRequest(number),
                Opening::Behind,
            );
            assert_eq!(screen, Screen::Same);
        }
        assert_eq!(
            (places(&tabs), active),
            (
                vec![
                    Place::PullRequests,
                    Place::PullRequest(3),
                    Place::PullRequest(4)
                ],
                0
            )
        );
    }

    #[test]
    fn opening_in_front_switches_to_the_tab_already_showing_it_or_adds_one() {
        let mut tabs = vec![
            Tab::new(Place::PullRequests),
            Tab::new(Place::PullRequest(3)),
        ];
        let mut active = 0;
        open_in_tabs(
            &mut tabs,
            &mut active,
            Place::PullRequest(3),
            Opening::InFront,
        );
        assert_eq!((tabs.len(), active), (2, 1));
        let screen = open_in_tabs(
            &mut tabs,
            &mut active,
            Place::PullRequest(9),
            Opening::InFront,
        );
        assert_eq!(screen, Screen::Changed);
        assert_eq!((places(&tabs)[2], active), (Place::PullRequest(9), 2));
    }

    #[test]
    fn the_conversation_keeps_its_left_edge_while_a_pane_opens() {
        let panel = 1600.;
        let (left, right) = content_insets(panel, CONVERSATION, 0.);
        assert_eq!((left, right), (416., 416.), "centered with no pane");
        for covered in [200., 416., 560., 704.] {
            let (left, right) = content_insets(panel, CONVERSATION, covered);
            assert_eq!(left, 416., "stays put with {covered} covered");
            assert_eq!(right, covered.max(416.));
        }
    }

    #[test]
    fn the_conversation_moves_left_only_once_it_is_as_narrow_as_it_reads() {
        let panel = 1400.;
        let (left, right) = content_insets(panel, CONVERSATION, 800.);
        assert_eq!(right, 800.);
        assert_eq!(left, 120., "moved left to keep {READABLE} to read in");
        assert_eq!(panel - left - right, READABLE);
    }

    #[test]
    fn a_pane_too_wide_to_sit_beside_covers_the_conversation_instead() {
        let panel = 900.;
        assert_eq!(content_insets(panel, CONVERSATION, 500.), (66., 66.));
    }

    #[test]
    fn the_pull_request_pages_fill_the_panel_and_a_conversation_does_not() {
        let panel = 1600.;
        assert_eq!(
            content_insets(panel, widest(Place::PullRequests), 0.),
            (0., 0.)
        );
        assert_eq!(
            content_insets(panel, widest(Place::Settings), 0.),
            (416., 416.)
        );
    }

    #[test]
    fn the_column_fills_the_panel_when_full_screen_or_too_wide_to_sit_beside() {
        let panel = 1600.;
        let wanted = (700., sheet::NARROWEST);
        assert_eq!(column_width(panel, wanted, false), 700.);
        assert_eq!(column_width(panel, wanted, true), panel - PANE_GAP * 2.);
        let narrow = READABLE + PANE_GAP * 2. + sheet::NARROWEST - 1.;
        assert_eq!(
            column_width(narrow, wanted, false),
            narrow - PANE_GAP * 2.,
            "no room beside the conversation, so it covers it"
        );
    }
}
