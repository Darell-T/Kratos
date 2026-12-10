//! The terminal panel: a pane of glass at the right of the window with a tab per shell, a menu of the shells
//! installed here, and the shell's grid drawn cell by cell in the user's terminal font and colors.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use alacritty_terminal::{
    event::Event,
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point as GridPoint, Side},
    selection::SelectionRange,
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags, search::Match},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, App, BorderStyle, Bounds, ClipboardItem, Context, ElementInputHandler, EventEmitter,
    FocusHandle, Focusable, Font, FontStyle, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point,
    Render, ScrollWheelEvent, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled,
    Task, TextAlign, TextRun, UnderlineStyle, Window, canvas, div, fill, font, outline, point, px,
    size,
};

mod find;
mod ime;
#[cfg(test)]
mod tests;

use crate::{
    assets::Icon,
    code::CodeStyle,
    frost::frosted,
    menu,
    terminal::{self, GridSize, Press, Session, ShellKind},
    terminal_panel::find::Search,
    theme,
};

const HEADER: f32 = 40.;
const RADIUS: f32 = 14.;
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 18.;
/// Room between the panel's edge and the grid.
const INSET: f32 = 12.;
/// The panel's height at first when it shares the column with the code sheet, and the least it can be dragged to.
pub(crate) const HEIGHT: f32 = 300.;
pub(crate) const LOWEST: f32 = 140.;
/// The terminal's width when it opens on its own, without the code sheet above it, and the narrowest it goes.
pub(crate) const WIDTH: f32 = 560.;
pub(crate) const NARROWEST: f32 = 360.;

/// What the panel asks of the window.
pub(crate) enum TerminalEvent {
    /// The last shell exited or was closed, so the panel has nothing to show.
    Empty,
    /// Ctrl+click on a project file's path, which opens in the code sheet.
    Open {
        path: SharedString,
        line: Option<u32>,
    },
}

/// One tab: its shell, the running session, and the task that hears the session's events.
struct Tab {
    id: u32,
    shell: &'static str,
    session: Rc<RefCell<Session>>,
    _events: Task<()>,
}

pub(crate) struct TerminalPanel {
    shells: Vec<ShellKind>,
    /// The shell the panel starts when it opens with none running.
    default: usize,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u32,
    folder: PathBuf,
    font: Font,
    ansi: [Hsla; 16],
    focus: FocusHandle,
    /// Whether the menu of shells is open, and why the last shell could not start, if it could not.
    menu: bool,
    failed: Option<SharedString>,
    /// Where the grid sat and how big a cell was when last drawn, to turn the pointer's place into a cell.
    grid: Rc<Cell<Bounds<Pixels>>>,
    cell: Rc<Cell<f32>>,
    /// Scrolling that has not yet added up to a whole line.
    scrolled: f32,
    /// What an input method is composing, drawn at the cursor until it is committed to the shell.
    composing: Option<SharedString>,
    /// The link under the pointer while Ctrl is held, underlined so the user sees Ctrl+click will open it.
    link: Option<Match>,
    search: Option<Search>,
}

impl EventEmitter<TerminalEvent> for TerminalPanel {}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalPanel {
    pub(crate) fn new(folder: PathBuf, style: &CodeStyle, cx: &mut Context<Self>) -> Self {
        Self {
            shells: terminal::shells(),
            default: 0,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            folder,
            font: font(style.terminal_font.clone()),
            ansi: style.ansi,
            focus: cx.focus_handle(),
            menu: false,
            failed: None,
            grid: Rc::new(Cell::new(Bounds::default())),
            cell: Rc::new(Cell::new(8.)),
            scrolled: 0.,
            composing: None,
            link: None,
            search: None,
        }
    }

    /// Opens the panel: starts the first shell if none is running, and puts the keyboard in the grid.
    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty()
            && let Some(shell) = self.shells.get(self.default).cloned()
        {
            self.start(&shell, cx);
        }
        self.focus.focus(window, cx);
    }

    /// The names of the shells found on this machine, in the order the menu lists them.
    pub(crate) fn shell_names(&self) -> Vec<&'static str> {
        self.shells.iter().map(|shell| shell.name).collect()
    }

    pub(crate) fn default_shell(&self) -> usize {
        self.default
    }

    /// Draws the shells in `style`'s terminal font and colors from the next frame.
    pub(crate) fn set_style(&mut self, style: &CodeStyle) {
        self.font = font(style.terminal_font.clone());
        self.ansi = style.ansi;
    }

    pub(crate) fn set_default(&mut self, index: usize) {
        if index < self.shells.len() {
            self.default = index;
        }
    }

    /// Sets the folder new shells start in. Shells already running stay where they are.
    pub(crate) fn set_folder(&mut self, folder: PathBuf) {
        self.folder = folder;
    }

    fn start(&mut self, shell: &ShellKind, cx: &mut Context<Self>) {
        let size = GridSize {
            columns: 80,
            lines: 24,
            cell_width: 8,
            cell_height: LINE_HEIGHT as u16,
        };
        let (session, events) = match Session::start(shell, &self.folder, size) {
            Ok(started) => started,
            Err(error) => {
                self.failed = Some(format!("{} didn't start: {error}", shell.name).into());
                cx.notify();
                return;
            }
        };
        let id = self.next_id;
        self.next_id += 1;
        let listen = cx.spawn(async move |panel, cx| {
            while let Ok(first) = events.recv().await {
                // Output arrives in bursts; handling a burst at once draws it once.
                let mut burst = vec![first];
                while let Ok(more) = events.try_recv() {
                    burst.push(more);
                }
                let heard = panel.update(cx, |panel, cx| panel.hear(id, burst, cx));
                if heard.is_err() {
                    break;
                }
            }
        });
        self.failed = None;
        self.tabs.push(Tab {
            id,
            shell: shell.name,
            session: Rc::new(RefCell::new(session)),
            _events: listen,
        });
        self.active = self.tabs.len() - 1;
        cx.notify();
    }

    fn hear(&mut self, id: u32, events: Vec<Event>, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        for event in events {
            let session = self.tabs[index].session.clone();
            match event {
                Event::Exit | Event::ChildExit(_) => {
                    self.close(index, cx);
                    return;
                }
                Event::ClipboardStore(_, text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text))
                }
                Event::ClipboardLoad(_, format) => {
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .unwrap_or_default();
                    session.borrow().write(format(&text).into_bytes());
                }
                other => session.borrow().answer(&other, &self.ansi),
            }
        }
        cx.notify();
    }

    fn close(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            cx.emit(TerminalEvent::Empty);
        }
        cx.notify();
    }

    fn session(&self) -> Option<Rc<RefCell<Session>>> {
        self.tabs.get(self.active).map(|tab| tab.session.clone())
    }

    fn key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.search_key(&event.keystroke, cx) {
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let selected = session
            .term
            .lock()
            .selection_to_string()
            .filter(|text| !text.is_empty());
        match Press::of(&event.keystroke, selected.is_some()) {
            Press::Window | Press::Text => return,
            Press::Find => {
                drop(session);
                self.open_search(cx);
            }
            Press::Copy => {
                if let Some(text) = selected {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                session.term.lock().selection = None;
            }
            Press::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    session.paste(&text);
                }
            }
            Press::Shell => {
                let mut term = session.term.lock();
                let Some(bytes) = terminal::encode(&event.keystroke, *term.mode()) else {
                    return;
                };
                term.selection = None;
                term.scroll_display(Scroll::Bottom);
                drop(term);
                session.write(bytes);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The cell under `position`, and which half of it.
    fn cell_at(&self, position: Point<Pixels>, display_offset: usize) -> (GridPoint, Side) {
        let grid = self.grid.get();
        let width = self.cell.get();
        let x = f32::from(position.x - grid.origin.x).max(0.);
        let y = f32::from(position.y - grid.origin.y).max(0.);
        let columns = (f32::from(grid.size.width) / width).floor().max(1.);
        let lines = (f32::from(grid.size.height) / LINE_HEIGHT).floor().max(1.);
        let column = (x / width).floor().min(columns - 1.);
        let line = (y / LINE_HEIGHT).floor().min(lines - 1.);
        let side = if x / width - column < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        (
            GridPoint::new(
                Line(line as i32 - display_offset as i32),
                Column(column as usize),
            ),
            side,
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.menu = false;
        if event.modifiers.secondary() && self.open_link(event.position, cx) {
            return;
        }
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let mut term = session.term.lock();
        let (cell, side) = self.cell_at(event.position, term.grid().display_offset());
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        term.selection = Some(Selection::new(kind, cell, side));
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.pressed_button {
            None => return self.hover(event.position, event.modifiers.secondary(), cx),
            Some(MouseButton::Left) => {}
            Some(_) => return,
        }
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let mut term = session.term.lock();
        let (cell, side) = self.cell_at(event.position, term.grid().display_offset());
        if let Some(selection) = term.selection.as_mut() {
            selection.update(cell, side);
            cx.notify();
        }
    }

    /// A right click copies what is selected, or pastes when nothing is, as Windows Terminal does.
    fn right_click(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        let session = session.borrow();
        let selected = session.term.lock().selection_to_string();
        match selected.filter(|text| !text.is_empty()) {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                session.term.lock().selection = None;
            }
            None => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    session.paste(&text);
                }
            }
        }
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        self.scrolled += f32::from(event.delta.pixel_delta(px(LINE_HEIGHT)).y) / LINE_HEIGHT;
        let lines = self.scrolled.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= lines as f32;
        let session = session.borrow();
        let mode = *session.term.lock().mode();
        // A full-screen program such as less or vim scrolls by the arrow keys instead of the history.
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let arrow: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            session.write(arrow.repeat(lines.unsigned_abs() as usize));
        } else {
            session.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        frosted(
            RADIUS,
            div()
                .size_full()
                .flex()
                .flex_col()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::well(0.93))
                .overflow_hidden()
                .child(self.header(cx))
                .when_some(self.search.as_ref(), |panel, search| {
                    panel.child(self.search_bar(search, cx))
                })
                .child(match self.session() {
                    Some(session) => self.grid(session, focused, cx).into_any_element(),
                    None => self.empty(cx).into_any_element(),
                }),
        )
    }
}

impl TerminalPanel {
    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let active = index == self.active;
            let group: SharedString = format!("terminal-tab-{}", tab.id).into();
            div()
                .id(("terminal-tab", tab.id as usize))
                .group(group.clone())
                .h(px(28.))
                .pl(px(10.))
                .pr(px(4.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(7.))
                .rounded(px(7.))
                .cursor_pointer()
                .text_color(if active {
                    theme::text()
                } else {
                    theme::text_muted()
                })
                .when(active, |tab| tab.bg(theme::on_glass()))
                .hover(|style| style.bg(theme::hover()))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.active = index;
                    panel.focus.focus(window, cx);
                    cx.notify();
                }))
                .child(Icon::TERMINAL.render(13., theme::text_muted()))
                .child(tab.shell)
                .child(
                    div()
                        .id(("close-terminal", tab.id as usize))
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .invisible()
                        .when(active, |close| close.visible())
                        .group_hover(group, |style| style.visible())
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            cx.stop_propagation();
                            panel.close(index, cx);
                        }))
                        .child(Icon::X.render(11., theme::text_muted())),
                )
        });
        div()
            .h(px(HEADER))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(theme::ink(0.06))
            .text_size(px(12.5))
            .child(
                div()
                    .id("terminal-tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(self.search_button(cx))
            .child(self.new_tab(cx))
    }

    /// The + button, which opens the menu of shells.
    fn new_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let default = self.default;
        let items = self.shells.iter().enumerate().map(|(index, shell)| {
            menu::item(("shell", index))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.menu = false;
                    if let Some(shell) = panel.shells.get(index).cloned() {
                        panel.start(&shell, cx);
                        panel.focus.focus(window, cx);
                    }
                }))
                .child(Icon::TERMINAL.render(13., theme::text_muted()))
                .child(div().flex_1().min_w_0().truncate().child(shell.name))
                .when(index == default, |item| {
                    item.child(menu::shortcut("Default"))
                })
                .into_any_element()
        });
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("new-terminal")
                    .h(px(28.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .rounded(px(7.))
                    .when(self.menu, |button| button.bg(theme::hover()))
                    .hover(|style| style.bg(theme::hover()))
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.menu = !panel.menu;
                        cx.notify();
                    }))
                    .child(Icon::PLUS.render(14., theme::text_muted()))
                    .child(Icon::CHEVRON_DOWN.render(11., theme::text_faint())),
            )
            .when(self.menu, |button| {
                button.child(div().absolute().top_0().right_0().child(menu::popover(
                    "shell-menu",
                    Anchor::TopRight,
                    point(px(0.), px(32.)),
                    240.,
                    cx.listener(|panel, _, _, cx| {
                        panel.menu = false;
                        cx.notify();
                    }),
                    std::iter::once(menu::heading("New terminal").into_any_element()).chain(items),
                )))
            })
    }

    /// No shell running: the shells to start, and why the last one failed if it did.
    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .text_size(px(12.5))
            .text_color(theme::text_muted())
            .child(match &self.failed {
                Some(reason) => div().text_color(theme::coral()).child(reason.clone()),
                None if self.shells.is_empty() => div().child("No shell found on this machine"),
                None => div().child("Start a terminal in this project"),
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(6.))
                    .children(self.shells.iter().enumerate().map(|(index, shell)| {
                        div()
                            .id(("start-shell", index))
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(px(7.))
                            .bg(theme::on_glass())
                            .text_color(theme::text_soft())
                            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                            .on_click(cx.listener(move |panel, _, window, cx| {
                                if let Some(shell) = panel.shells.get(index).cloned() {
                                    panel.start(&shell, cx);
                                    panel.focus.focus(window, cx);
                                }
                            }))
                            .child(Icon::TERMINAL.render(13., theme::text_muted()))
                            .child(shell.name)
                    })),
            )
    }

    /// The shell's grid, which takes the keyboard when clicked.
    fn grid(
        &self,
        session: Rc<RefCell<Session>>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let found = self.found(&session);
        let painter = Painter {
            session,
            font: self.font.clone(),
            ansi: self.ansi,
            focused,
            grid: self.grid.clone(),
            cell: self.cell.clone(),
            composing: self.composing.clone(),
            link: self.link.clone(),
            found,
        };
        let panel = cx.entity();
        let keys = self.focus.clone();
        div()
            .id("terminal-grid")
            .track_focus(&self.focus)
            .key_context("Terminal")
            .flex_1()
            .min_h_0()
            .p(px(INSET))
            .pr(px(INSET - 4.))
            .map(|grid| match self.link {
                Some(_) => grid.cursor_pointer(),
                None => grid.cursor_text(),
            })
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|panel, _, _, cx| panel.right_click(cx)),
            )
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(cx.listener(|panel, event, _, cx| panel.scroll(event, cx)))
            .child(
                canvas(
                    {
                        let painter = painter.clone();
                        move |bounds, window, _| painter.fit(bounds, window)
                    },
                    move |bounds, width, window, cx| {
                        window.handle_input(&keys, ElementInputHandler::new(bounds, panel), cx);
                        painter.paint(bounds, width, window, cx);
                    },
                )
                .size_full(),
            )
    }
}

/// Draws a session's grid into the bounds the layout gave it.
#[derive(Clone)]
struct Painter {
    session: Rc<RefCell<Session>>,
    font: Font,
    ansi: [Hsla; 16],
    focused: bool,
    grid: Rc<Cell<Bounds<Pixels>>>,
    cell: Rc<Cell<f32>>,
    composing: Option<SharedString>,
    link: Option<Match>,
    /// The search's matches in view, the one it stopped on first.
    found: Vec<Match>,
}

/// A stretch of one row whose cells look alike, drawn as one piece of text.
struct Stretch {
    column: usize,
    text: String,
    cells: usize,
    fg: Hsla,
    bg: Option<Hsla>,
    flags: Flags,
    /// A wide character fills two cells, so nothing joins its stretch.
    wide: bool,
}

impl Painter {
    /// Fits the shell to the bounds: as many whole cells as fit. Gives back a cell's width.
    fn fit(&self, bounds: Bounds<Pixels>, window: &mut Window) -> Pixels {
        let text = window.text_system();
        let id = text.resolve_font(&self.font);
        let width = text
            .advance(id, px(FONT_SIZE), 'm')
            .map(|advance| advance.width)
            .unwrap_or(px(FONT_SIZE * 0.6));
        let columns = (f32::from(bounds.size.width) / f32::from(width)).floor() as u16;
        let lines = (f32::from(bounds.size.height) / LINE_HEIGHT).floor() as u16;
        self.session.borrow_mut().resize(GridSize {
            columns: columns.max(2),
            lines: lines.max(1),
            cell_width: f32::from(width).round() as u16,
            cell_height: LINE_HEIGHT as u16,
        });
        self.grid.set(bounds);
        self.cell.set(f32::from(width));
        width
    }

    fn paint(&self, bounds: Bounds<Pixels>, width: Pixels, window: &mut Window, cx: &mut App) {
        let session = self.session.borrow();
        let term = session.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset;
        let colors = *content.colors;
        let selection = content.selection;
        let mut rows: Vec<Vec<Stretch>> = (0..term.screen_lines()).map(|_| Vec::new()).collect();
        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let Ok(row) = usize::try_from(indexed.point.line.0 + offset as i32) else {
                continue;
            };
            let Some(row) = rows.get_mut(row) else {
                continue;
            };
            let mut fg = terminal::color(cell.fg, &colors, &self.ansi);
            let mut bg = (cell.bg != Color::Named(NamedColor::Background))
                .then(|| terminal::color(cell.bg, &colors, &self.ansi));
            if cell.flags.contains(Flags::INVERSE) {
                let back = bg.unwrap_or(theme::well(1.).into());
                bg = Some(fg);
                fg = back;
            }
            if cell.flags.contains(Flags::DIM) {
                fg = fg.opacity(0.7);
            }
            bg = self.lit(indexed.point, selection).or(bg);
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let mut look =
                cell.flags & (Flags::BOLD_ITALIC | Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            if self
                .link
                .as_ref()
                .is_some_and(|link| link.contains(&indexed.point))
            {
                look |= Flags::UNDERLINE;
            }
            let column = indexed.point.column.0;
            let continues = row.last().is_some_and(|last: &Stretch| {
                !wide
                    && !last.wide
                    && last.column + last.cells == column
                    && last.fg == fg
                    && last.bg == bg
                    && last.flags == look
            });
            let c = if cell.flags.contains(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            if continues && let Some(last) = row.last_mut() {
                last.text.push(c);
                last.cells += 1;
            } else {
                row.push(Stretch {
                    column,
                    text: c.to_string(),
                    cells: if wide { 2 } else { 1 },
                    fg,
                    bg,
                    flags: look,
                    wide,
                });
            }
        }
        let origin = bounds.origin;
        let line = px(LINE_HEIGHT);
        for (index, row) in rows.iter().enumerate() {
            let y = origin.y + line * index as f32;
            for stretch in row {
                let at = point(origin.x + width * stretch.column as f32, y);
                if let Some(bg) = stretch.bg {
                    window.paint_quad(fill(
                        Bounds::new(at, size(width * stretch.cells as f32, line)),
                        bg,
                    ));
                }
                if stretch.text.trim().is_empty()
                    && !stretch.flags.intersects(Flags::ALL_UNDERLINES)
                {
                    continue;
                }
                self.text(
                    &stretch.text,
                    (stretch.fg, stretch.flags),
                    at,
                    width,
                    window,
                    cx,
                );
            }
        }
        let cursor = content.cursor;
        let Ok(row) = usize::try_from(cursor.point.line.0 + offset as i32) else {
            return;
        };
        if cursor.shape == CursorShape::Hidden || row >= rows.len() {
            return;
        }
        let at = point(
            origin.x + width * cursor.point.column.0 as f32,
            origin.y + line * row as f32,
        );
        if let Some(text) = &self.composing {
            self.compose(text, at, window, cx);
            return;
        }
        let color: Hsla = theme::text().into();
        let block = Bounds::new(at, size(width, line));
        match (self.focused, cursor.shape) {
            (true, CursorShape::Beam) => {
                window.paint_quad(fill(Bounds::new(at, size(px(2.), line)), color));
            }
            (true, CursorShape::Underline) => window.paint_quad(fill(
                Bounds::new(point(at.x, at.y + line - px(2.)), size(width, px(2.))),
                color,
            )),
            (true, _) => {
                window.paint_quad(fill(block, color.opacity(0.9)));
                let under = term.grid()[cursor.point].c;
                if under != ' ' {
                    let dark: Hsla = theme::well(1.).into();
                    self.text(
                        &under.to_string(),
                        (dark, Flags::empty()),
                        at,
                        width,
                        window,
                        cx,
                    );
                }
            }
            (false, _) => window.paint_quad(outline(block, color.opacity(0.6), BorderStyle::Solid)),
        }
    }

    /// Draws `text` in its color and look, one cell per character from `at`.
    fn text(
        &self,
        text: &str,
        (color, flags): (Hsla, Flags),
        at: Point<Pixels>,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut font = self.font.clone();
        if flags.contains(Flags::BOLD) {
            font.weight = FontWeight::BOLD;
        }
        if flags.contains(Flags::ITALIC) {
            font.style = FontStyle::Italic;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color,
            background_color: None,
            underline: flags
                .intersects(Flags::ALL_UNDERLINES)
                .then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(color),
                    wavy: flags.contains(Flags::UNDERCURL),
                }),
            strikethrough: flags
                .contains(Flags::STRIKEOUT)
                .then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(color),
                }),
        };
        let shaped = window.text_system().shape_line(
            text.to_owned().into(),
            px(FONT_SIZE),
            &[run],
            Some(width),
        );
        // Painting fails only if the glyph atlas is lost, and the next frame paints again.
        shaped
            .paint(at, px(LINE_HEIGHT), TextAlign::Left, None, window, cx)
            .ok();
    }

    /// The color a cell takes when it is selected or the search found it, if it is either.
    fn lit(&self, point: GridPoint, selection: Option<SelectionRange>) -> Option<Hsla> {
        if selection.is_some_and(|range| range.contains(point)) {
            return Some(theme::with_alpha(theme::text(), 0.25).into());
        }
        let index = self.found.iter().position(|found| found.contains(&point))?;
        let alpha = if index == 0 { 0.55 } else { 0.22 };
        Some(theme::with_alpha(theme::accent(), alpha).into())
    }

    /// Draws what an input method is composing over the cursor, underlined, at its natural width, since its
    /// characters may be wide.
    fn compose(&self, text: &str, at: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let color: Hsla = theme::text().into();
        let run = TextRun {
            len: text.len(),
            font: self.font.clone(),
            color,
            background_color: None,
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: None,
        };
        let shaped =
            window
                .text_system()
                .shape_line(text.to_owned().into(), px(FONT_SIZE), &[run], None);
        window.paint_quad(fill(
            Bounds::new(at, size(shaped.width, px(LINE_HEIGHT))),
            theme::well(1.),
        ));
        shaped
            .paint(at, px(LINE_HEIGHT), TextAlign::Left, None, window, cx)
            .ok();
    }
}
