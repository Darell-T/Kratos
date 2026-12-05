//! The window: a frame (title bar, sidebar, margins) of tinted glass over the system's blur of whatever is behind the
//! window, and the rounded main panel, which is solid and shows the wallpaper.

use std::{path::PathBuf, rc::Rc, sync::Arc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext, Bounds, Context, Div, Entity, Focusable, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Render, RenderImage, ScrollHandle, SharedString, Size,
    Styled, Task, Window, div, img, point, px, size,
};
use gpui_base::input::{InputEvent, TextareaState};

use crate::{
    agent::{self, OpenFile, Turn},
    code::CodeStyle,
    composer::{self, SAMPLE_CONTEXT_USED, SendAction, State},
    diff::Diff,
    home::{home, wallpaper_focus},
    picker::{ModelPicker, Pick},
    provider::Provider,
    search::{self, Results},
    session::{self, Section},
    sheet::{self, Action, Contents, OpenIn, Searched, View, sheet},
    sidebar::{self, sidebar},
    theme,
    thread::{Entry, thread, title_from},
    title_bar::{self, Bar, title_bar},
    tree::FileTree,
    usage::UsageStack,
    wallpaper::Wallpaper,
    zed,
};

/// The gap between the main panel and the window's right and bottom edges.
const PANEL_MARGIN: f32 = 8.;
const PANEL_RADIUS: f32 = 12.;
/// The gap around the code sheet inside the main panel.
const PANE_GAP: f32 = 10.;
/// The narrowest the conversation gets beside a pane before the pane covers it instead.
const READABLE: f32 = 480.;
/// How wide the strip along a pane's left edge is that drags it wider or narrower.
const EDGE: f32 = 8.;
/// How long typing must pause before the project is searched.
const SEARCH_PAUSE: std::time::Duration = std::time::Duration::from_millis(160);

/// What the main panel shows.
enum Screen {
    /// The composer that starts a new thread.
    Home,
    /// A thread started from it.
    Thread {
        title: SharedString,
        entries: Vec<Entry>,
        /// The provider the thread runs on, which its tab shows.
        provider: Provider,
    },
}

pub(crate) struct Shell {
    wallpaper: Option<Wallpaper>,
    screen: Screen,
    /// The new-thread composer's message, and the reply capsule's.
    message: Entity<TextareaState>,
    reply: Entity<TextareaState>,
    usage: Entity<UsageStack>,
    transcript: ScrollHandle,
    /// Moves the agent's turns on, tick by tick, while any is working.
    playback: Option<Task<()>>,
    /// The folder the thread works in, and the file open in the side panel, if any.
    project: PathBuf,
    /// The project's files, the code sheet over the thread and the file it shows, and the session card.
    tree: FileTree,
    sheet_open: bool,
    view: Option<View>,
    /// Whether the session card shows: by the user's choice once they toggle it, and otherwise once the thread has
    /// changed a file.
    session_open: Option<bool>,
    hidden: Vec<Section>,
    /// The widths the user dragged the card and the sheet to, and the drag under way, if any.
    card_width: f32,
    sheet_width: f32,
    resizing: Option<Resizing>,
    open_in: Entity<OpenIn>,
    code_style: CodeStyle,
    /// The project search: its box, what it found, the search under way, and where the sheet's code is scrolled to.
    search: Entity<TextareaState>,
    /// The query the box holds, and what was found for which query: results for an older query are not shown.
    query: String,
    results: Option<(String, Results)>,
    searching: Option<Task<()>>,
    sheet_scroll: ScrollHandle,
    sidebar_open: bool,
    /// The provider a new thread starts on.
    provider: Provider,
    picker: Entity<ModelPicker>,
}

/// A pane on the right of a thread that can be dragged wider or narrower by its left edge.
#[derive(Clone, Copy)]
enum Pane {
    Card,
    Sheet,
}

/// A drag of a pane's left edge: where it started and how wide the pane was then.
#[derive(Clone, Copy)]
struct Resizing {
    pane: Pane,
    from_x: Pixels,
    from_width: f32,
}

/// The wallpaper dithered for this frame, and where it sits in the main panel.
struct Picture {
    image: Arc<RenderImage>,
    bounds: Bounds<Pixels>,
}

impl Shell {
    pub(crate) fn new(
        wallpaper: Option<Wallpaper>,
        project: PathBuf,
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
        let shell = cx.weak_entity();
        let pick: Pick = Rc::new(move |provider, _, cx| {
            shell
                .update(cx, |shell, cx| {
                    shell.switch_to(provider);
                    cx.notify();
                })
                .ok();
        });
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
        Self {
            wallpaper,
            screen: Screen::Home,
            message,
            reply,
            usage: cx.new(|_| UsageStack::default()),
            transcript: ScrollHandle::new(),
            playback: None,
            tree: FileTree::new(project.clone()),
            project,
            sheet_open: false,
            view: None,
            session_open: None,
            hidden: Vec::new(),
            card_width: session::WIDTH,
            sheet_width: sheet::WIDTH,
            resizing: None,
            open_in: cx.new(|_| OpenIn::new()),
            code_style: zed::code_style().unwrap_or_default(),
            search,
            query: String::new(),
            results: None,
            searching: None,
            sheet_scroll: ScrollHandle::new(),
            sidebar_open: true,
            provider: Provider::default(),
            picker: cx.new(|_| ModelPicker::new(pick)),
        }
    }

    /// The input on screen: the new-thread composer's at home, the reply capsule's in a thread.
    fn input(&self) -> &Entity<TextareaState> {
        match self.screen {
            Screen::Home => &self.message,
            Screen::Thread { .. } => &self.reply,
        }
    }

    /// Sends what the input on screen holds, and the agent answers it. From home it starts a thread; in a thread it
    /// adds to it.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input().clone();
        let text: SharedString = input.read(cx).value().trim().to_owned().into();
        if text.is_empty() {
            return;
        }
        input.update(cx, |state, cx| state.clean(window, cx));
        let exchange = [
            Entry::You(text.clone()),
            Entry::Agent(Turn::new(agent::SAMPLE)),
        ];
        match &mut self.screen {
            Screen::Home => {
                self.screen = Screen::Thread {
                    title: title_from(&text),
                    entries: exchange.into(),
                    provider: self.provider,
                };
                self.reply.update(cx, |state, cx| state.focus(window, cx));
            }
            Screen::Thread { entries, .. } => entries.extend(exchange),
        }
        self.transcript.scroll_to_bottom();
        self.play(cx);
        cx.notify();
    }

    /// Starts moving the thread's turns on. A playback already running is dropped, which stops it, so one moves them.
    fn play(&mut self, cx: &mut Context<Self>) {
        self.playback = Some(cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor().timer(agent::TICK).await;
                let working = shell.update(cx, |shell, cx| {
                    let working = shell.advance();
                    shell.transcript.scroll_to_bottom();
                    cx.notify();
                    working
                });
                if !matches!(working, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Moves every working turn on one tick. Says whether any is still working.
    fn advance(&mut self) -> bool {
        let Screen::Thread { entries, .. } = &mut self.screen else {
            return false;
        };
        entries
            .iter_mut()
            .fold(false, |working, entry| match entry {
                Entry::Agent(turn) => turn.advance() | working,
                Entry::You(_) => working,
            })
    }

    /// The files the thread changed, each with its latest diff, in the order they were first changed.
    fn changes(&self) -> Vec<&'static Diff> {
        let Screen::Thread { entries, .. } = &self.screen else {
            return Vec::new();
        };
        let mut changes: Vec<&'static Diff> = Vec::new();
        let edits = entries.iter().flat_map(|entry| match entry {
            Entry::Agent(turn) => turn.edits().collect(),
            Entry::You(_) => Vec::new(),
        });
        for diff in edits {
            match changes.iter_mut().find(|known| known.path == diff.path) {
                Some(known) => *known = diff,
                None => changes.push(diff),
            }
        }
        changes
    }

    /// Where the search stands for the query the box holds.
    fn search_state(&self) -> Searched<'_> {
        match &self.results {
            _ if self.query.is_empty() => Searched::Idle,
            Some((query, results)) if *query == self.query => Searched::Found(results),
            _ => Searched::Searching,
        }
    }

    /// Switches the thread on screen, or the next new thread at home, to `provider`.
    fn switch_to(&mut self, provider: Provider) {
        match &mut self.screen {
            Screen::Home => self.provider = provider,
            Screen::Thread {
                provider: thread, ..
            } => *thread = provider,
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
            .set_offset(point(px(0.), -px(above * self.code_style.line_height())));
    }

    /// Opens `path` in the code sheet: its diff if the thread changed it, the file otherwise.
    fn open_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.open_at(path, None, cx);
        self.sheet_scroll.set_offset(point(px(0.), px(0.)));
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

    /// The handler a thread's files call to open in the code sheet.
    fn open_action(cx: &Context<Self>) -> OpenFile {
        let shell = cx.weak_entity();
        Rc::new(move |path, _, cx| {
            shell.update(cx, |shell, cx| shell.open_file(path, cx)).ok();
        })
    }

    /// An action that changes the shell and redraws it.
    fn action(cx: &Context<Self>, change: impl Fn(&mut Self) + 'static) -> Action {
        let shell = cx.weak_entity();
        Rc::new(move |_, cx| {
            shell
                .update(cx, |shell, cx| {
                    change(shell);
                    cx.notify();
                })
                .ok();
        })
    }

    fn sheet_actions(cx: &Context<Self>) -> sheet::Actions {
        let shell = cx.weak_entity();
        let opener = cx.weak_entity();
        sheet::Actions {
            open: Self::open_action(cx),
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
            close: Self::action(cx, |shell| shell.sheet_open = false),
        }
    }

    /// Whether the session card shows: never over the sheet, and otherwise as the user chose or once there are
    /// changes.
    fn card_shown(&self, changes: &[&'static Diff]) -> bool {
        !self.sheet_open && self.session_open.unwrap_or(!changes.is_empty())
    }

    fn toggle_card(&mut self) {
        let shown = self.session_open.unwrap_or(!self.changes().is_empty());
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

    /// Follows a drag of a pane's edge to `x`, keeping the pane between its narrowest and widest.
    fn resize(&mut self, x: Pixels, window: &Window) {
        let Some(drag) = self.resizing else {
            return;
        };
        let width = drag.from_width + f32::from(drag.from_x - x);
        match drag.pane {
            Pane::Card => self.card_width = width.clamp(session::NARROWEST, session::WIDEST),
            Pane::Sheet => {
                let widest = f32::from(panel_size(window, self.sidebar_open).width) - PANE_GAP * 2.;
                self.sheet_width = width.clamp(sheet::NARROWEST, widest.max(sheet::NARROWEST));
            }
        }
    }

    /// A strip along the left of a pane, which starts a drag of the pane's width when pressed.
    fn edge(pane: Pane, width: f32, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id(match pane {
                Pane::Card => "card-edge",
                Pane::Sheet => "sheet-edge",
            })
            .w(px(EDGE))
            .flex_none()
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                    shell.resizing = Some(Resizing {
                        pane,
                        from_x: event.position.x,
                        from_width: width,
                    });
                    cx.stop_propagation();
                }),
            )
    }

    /// A pane at the right of the thread with its edge strip beside it, `right` in from the panel's edge.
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
            .child(div().flex_1().min_w_0().child(content))
    }

    /// A thread: the conversation, the session card at its top right, and the code sheet over it when open. The
    /// conversation re-centers in the room the card or the sheet leaves, if that room is wide enough to read in.
    fn thread_view(
        &self,
        entries: &[Entry],
        state: State,
        send: SendAction,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let changes = self.changes();
        let card_shown = self.card_shown(&changes);
        let panel = f32::from(panel_size(window, self.sidebar_open).width);
        let sheet_width = self.sheet_width.min(panel - PANE_GAP * 2.);
        let covered = if self.sheet_open {
            sheet_width + PANE_GAP * 2.
        } else if card_shown {
            self.card_width + 24.
        } else {
            0.
        };
        let room = if panel - covered >= READABLE {
            covered
        } else {
            0.
        };
        let session = session::Actions {
            open: Self::open_action(cx),
            view_code: Self::action(cx, |shell| shell.sheet_open = true),
            toggle: {
                let shell = cx.weak_entity();
                Rc::new(move |section, _, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            shell.toggle_section(section);
                            cx.notify();
                        })
                        .ok();
                })
            },
        };
        div()
            .relative()
            .size_full()
            .child(div().size_full().pr(px(room)).child(thread(
                entries,
                &self.transcript,
                &self.reply,
                state,
                send,
                self.picker.clone(),
                &Self::open_action(cx),
            )))
            .when(card_shown, |content| {
                content.child(
                    Self::pane(
                        Pane::Card,
                        self.card_width,
                        12.,
                        session::card(
                            &session::Contents {
                                changes: &changes,
                                context_used: SAMPLE_CONTEXT_USED,
                                hidden: &self.hidden,
                            },
                            &session,
                        ),
                        cx,
                    )
                    .top(px(12.)),
                )
            })
            .when(self.sheet_open, |content| {
                content.child(
                    Self::pane(
                        Pane::Sheet,
                        sheet_width,
                        PANE_GAP,
                        sheet(
                            Contents {
                                view: self.view.as_ref(),
                                rows: self.tree.rows(),
                                changes: &changes,
                                search: &self.search,
                                search_state: self.search_state(),
                                scroll: &self.sheet_scroll,
                                width: sheet_width,
                            },
                            self.open_in.clone(),
                            &self.code_style,
                            &Self::sheet_actions(cx),
                        ),
                        cx,
                    )
                    .top(px(PANE_GAP))
                    .bottom(px(PANE_GAP)),
                )
            })
            .into_any_element()
    }

    fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session_open = None;
        self.sheet_open = false;
        self.view = None;
        self.screen = Screen::Home;
        self.message.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// The send handler both composers' buttons call.
    fn send_action(cx: &Context<Self>) -> SendAction {
        let shell = cx.weak_entity();
        Rc::new(move |window, cx| {
            shell.update(cx, |shell, cx| shell.send(window, cx)).ok();
        })
    }

    /// Places the wallpaper in the main panel, with its subject looking out above the composer.
    fn picture(&mut self, window: &mut Window) -> Option<Picture> {
        let wallpaper = self.wallpaper.as_mut()?;
        let panel = panel_size(window, self.sidebar_open);
        let placed = wallpaper.placement(panel, wallpaper_focus(panel));
        // Snapped to whole screen pixels, so the dither's dots land on the screen's own pixels.
        let scale = window.scale_factor();
        let snap = |length: Pixels| (f32::from(length) * scale).round();
        let pixels = size(
            snap(placed.size.width) as u32,
            snap(placed.size.height) as u32,
        );
        Some(Picture {
            image: wallpaper.image_at(pixels, window),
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
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // At home the wallpaper fills the main panel; a thread sits on the same frosted glass as the sidebar.
        let at_home = matches!(self.screen, Screen::Home);
        let picture = if at_home { self.picture(window) } else { None };
        let input = self.input();
        let state = State {
            has_text: !input.read(cx).value().trim().is_empty(),
            focused: input.focus_handle(cx).is_focused(window),
        };
        let send = Self::send_action(cx);
        // The picker shows the provider of what is on screen: the thread's, or at home the next thread's.
        let current = match &self.screen {
            Screen::Home => self.provider,
            Screen::Thread { provider, .. } => *provider,
        };
        self.picker.update(cx, |picker, _| picker.current = current);
        let (title, provider, content) = match &self.screen {
            Screen::Home => (
                SharedString::from("New thread"),
                self.provider,
                home(&self.message, state, send, self.picker.clone()).into_any_element(),
            ),
            Screen::Thread {
                title,
                entries,
                provider,
            } => (
                title.clone(),
                *provider,
                self.thread_view(entries, state, send, window, cx),
            ),
        };
        let session_toggle = (!at_home).then(|| {
            (
                self.card_shown(&self.changes()),
                Self::action(cx, Self::toggle_card),
            )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::chrome_glass())
            .text_color(theme::text())
            .font_family(theme::UI_FONT)
            .text_size(px(14.))
            // Esc closes the code sheet.
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && shell.sheet_open {
                    shell.sheet_open = false;
                    cx.notify();
                }
            }))
            // A pane's edge, once pressed, follows the pointer anywhere in the window until the button is let go.
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                if shell.resizing.is_some() {
                    shell.resize(event.position.x, window);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _: &MouseUpEvent, _, _| shell.resizing = None),
            )
            .child(title_bar(Bar {
                title,
                provider,
                sidebar: (
                    self.sidebar_open,
                    Self::action(cx, |shell| shell.sidebar_open = !shell.sidebar_open),
                ),
                session: session_toggle,
                usage: self.usage.clone(),
            }))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.sidebar_open, |row| {
                        row.child(sidebar(cx.listener(|shell, _, window, cx| {
                            shell.new_thread(window, cx);
                        })))
                    })
                    .child(main_panel(picture, at_home, self.sidebar_open, content)),
            )
    }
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
        img(ImageSource::Render(self.image))
            .absolute()
            .left(self.bounds.origin.x)
            .top(self.bounds.origin.y)
            .w(self.bounds.size.width)
            .h(self.bounds.size.height)
    }
}

fn main_panel(
    picture: Option<Picture>,
    solid: bool,
    beside_sidebar: bool,
    content: AnyElement,
) -> impl IntoElement {
    div()
        .relative()
        // Without the sidebar, the panel keeps the same margin on its left as on its right.
        .when(!beside_sidebar, |panel| panel.ml(px(PANEL_MARGIN)))
        .flex_1()
        .min_w_0()
        .mr(px(PANEL_MARGIN))
        .mb(px(PANEL_MARGIN))
        .rounded(px(PANEL_RADIUS))
        .border_1()
        .border_color(theme::glass_rim())
        .bg(if solid {
            theme::window()
        } else {
            theme::glass()
        })
        .overflow_hidden()
        .children(picture.map(Picture::element))
        .child(div().absolute().size_full().child(content))
}

/// The main panel's inside size, from the window's: what the title bar, the sidebar, the margins and the 1px border
/// leave.
fn panel_size(window: &Window, sidebar_open: bool) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let beside = if sidebar_open {
        sidebar::WIDTH
    } else {
        PANEL_MARGIN
    };
    size(
        viewport.width - px(beside + PANEL_MARGIN + 2.),
        viewport.height - px(title_bar::HEIGHT + PANEL_MARGIN + 2.),
    )
}
