use std::{path::Path, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, SharedString, Size, Styled, Task, Window, div,
    px, size,
};
use gpui_base::input::{InputEvent, TextareaState};

use super::Shell;
use crate::{
    code::CodeStyle,
    diff::Diff,
    git_tab::{GitEvent, GitTab},
    motion::{Glide, Presence},
    saved::Saved,
    search::{self, Results},
    session::{self, Section},
    sheet::{self, Contents, OpenIn, Searched, Side, View, sheet},
    sidebar,
    terminal_panel::{self, TerminalEvent, TerminalPanel},
    threads::Place,
    title_bar, ui,
};

const PANE_GAP: f32 = 10.;
const MIN_CONTENT_WIDTH: f32 = 480.;
const MAX_CONVERSATION_WIDTH: f32 = 768.;
const RESIZE_HANDLE_WIDTH: f32 = 8.;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(160);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SheetSize {
    Beside,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColumnContent {
    Sheet(SheetSize),
    Terminal,
    Both(SheetSize),
}

impl ColumnContent {
    pub(super) fn has_sheet(self) -> bool {
        matches!(self, Self::Sheet(_) | Self::Both(_))
    }

    pub(super) fn has_terminal(self) -> bool {
        matches!(self, Self::Terminal | Self::Both(_))
    }

    fn is_full_sheet(self) -> bool {
        matches!(
            self,
            Self::Sheet(SheetSize::Full) | Self::Both(SheetSize::Full)
        )
    }

    fn unfull(self) -> Self {
        match self {
            Self::Sheet(_) => Self::Sheet(SheetSize::Beside),
            Self::Both(_) => Self::Both(SheetSize::Beside),
            Self::Terminal => Self::Terminal,
        }
    }

    fn toggle_full(self) -> Self {
        match self {
            Self::Sheet(SheetSize::Beside) => Self::Sheet(SheetSize::Full),
            Self::Sheet(SheetSize::Full) => Self::Sheet(SheetSize::Beside),
            Self::Both(SheetSize::Beside) => Self::Both(SheetSize::Full),
            Self::Both(SheetSize::Full) => Self::Both(SheetSize::Beside),
            Self::Terminal => Self::Terminal,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum RightDock {
    #[default]
    Closed,
    SessionCard,
    Column(ColumnContent),
}

impl RightDock {
    pub(super) fn is_sheet_open(self) -> bool {
        matches!(self, Self::Column(content) if content.has_sheet())
    }

    pub(super) fn is_terminal_open(self) -> bool {
        matches!(self, Self::Column(content) if content.has_terminal())
    }

    pub(super) fn is_full_sheet(self) -> bool {
        matches!(self, Self::Column(content) if content.is_full_sheet())
    }

    pub(super) fn open_sheet(&mut self) {
        *self = match *self {
            Self::Closed | Self::SessionCard => {
                Self::Column(ColumnContent::Sheet(SheetSize::Beside))
            }
            Self::Column(ColumnContent::Terminal) => {
                Self::Column(ColumnContent::Both(SheetSize::Beside))
            }
            Self::Column(content) => Self::Column(content),
        };
    }

    pub(super) fn close_sheet(&mut self) {
        *self = match *self {
            Self::Column(ColumnContent::Both(_)) => Self::Column(ColumnContent::Terminal),
            Self::Column(ColumnContent::Sheet(_)) => Self::Closed,
            other => other,
        };
    }

    pub(super) fn unfull_sheet(&mut self) {
        if let Self::Column(content) = *self {
            *self = Self::Column(content.unfull());
        }
    }

    pub(super) fn toggle_sheet_full(&mut self) {
        if let Self::Column(content) = *self {
            *self = Self::Column(content.toggle_full());
        }
    }

    pub(super) fn open_terminal(&mut self) {
        *self = match *self {
            Self::Closed | Self::SessionCard => Self::Column(ColumnContent::Terminal),
            Self::Column(ColumnContent::Sheet(size)) => Self::Column(ColumnContent::Both(size)),
            Self::Column(content) => Self::Column(content),
        };
    }

    pub(super) fn close_terminal(&mut self) {
        *self = match *self {
            Self::Column(ColumnContent::Both(size)) => Self::Column(ColumnContent::Sheet(size)),
            Self::Column(ColumnContent::Terminal) => Self::Closed,
            other => other,
        };
    }
}

#[derive(Clone, Copy)]
enum ResizeTarget {
    Card,
    SheetColumn,
    TerminalColumn,
    TerminalHeight,
}

#[derive(Clone, Copy)]
pub(super) struct ResizeDrag {
    target: ResizeTarget,
    start_pos: Pixels,
    start_size: f32,
}

#[derive(Clone, Copy, Default)]
pub(super) enum DragState {
    #[default]
    Idle,
    Active(ResizeDrag),
}

#[derive(Default)]
pub(super) enum SearchState {
    #[default]
    Idle,
    Searching {
        query: String,
        _task: Task<()>,
    },
    Found(Results),
}

pub(super) struct ProjectSearch {
    input: Entity<TextareaState>,
    pub(super) state: SearchState,
}

pub(super) struct PaneState {
    pub(super) dock: RightDock,
    pub(super) view: Option<View>,
    pub(super) side: Side,
    pub(super) git: Entity<GitTab>,
    pub(super) terminal: Entity<TerminalPanel>,
    pub(super) terminal_height: f32,
    collapsed_sections: Vec<Section>,
    pub(super) card_width: f32,
    pub(super) column_width: f32,
    pub(super) terminal_width: f32,
    pub(super) drag: DragState,
    pub(super) open_in: Entity<OpenIn>,
    pub(super) search: ProjectSearch,
    pub(super) sheet_scroll: Glide,
    card_motion: Presence,
    column_motion: Presence,
    last_column: ColumnContent,
}

impl PaneState {
    pub(super) fn new(
        project: &Path,
        saved: &Saved,
        code_style: &CodeStyle,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let search_input = cx.new(|cx| ui::textarea((1, 1), "Search files and code", window, cx));
        cx.subscribe_in(
            &search_input,
            window,
            |shell, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    shell.run_search(cx);
                }
            },
        )
        .detach();
        let terminal = cx.new(|cx| {
            let mut panel = TerminalPanel::new(project.to_path_buf(), code_style, cx);
            if let Some(index) = panel
                .shell_names()
                .iter()
                .position(|name| Some(*name) == saved.shell.as_deref())
            {
                panel.set_default(index);
            }
            panel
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
        let git = cx.new(|cx| GitTab::new(project.to_path_buf(), window, cx));
        cx.subscribe(&git, |shell, _, event: &GitEvent, cx| {
            shell.show_change(event, cx);
        })
        .detach();
        Self {
            dock: RightDock::Closed,
            view: None,
            side: Side::default(),
            git,
            terminal,
            terminal_height: saved.layout.terminal_height,
            collapsed_sections: Vec::new(),
            card_width: saved.layout.card_width,
            column_width: saved.layout.column_width,
            terminal_width: saved.layout.terminal_width,
            drag: DragState::Idle,
            open_in: cx.new(|_| OpenIn::new()),
            search: ProjectSearch {
                input: search_input,
                state: SearchState::Idle,
            },
            sheet_scroll: Glide::new(),
            card_motion: Presence::new(false),
            column_motion: Presence::new(false),
            last_column: ColumnContent::Sheet(SheetSize::Beside),
        }
    }
}

impl Shell {
    fn search_state(&self) -> Searched<'_> {
        match &self.panes.search.state {
            SearchState::Idle => Searched::Idle,
            SearchState::Searching { .. } => Searched::Searching,
            SearchState::Found(results) => Searched::Found(results),
        }
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.panes.search.input.read(cx).value().trim().to_owned();
        if query.is_empty() {
            self.panes.search.state = SearchState::Idle;
            cx.notify();
            return;
        }
        let expected_root = self.project.clone();
        let root = expected_root.clone();
        let search_query = query.clone();
        let task = cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let (results_query, found) = cx
                .background_executor()
                .spawn(async move {
                    let found = search::search(&root, &search_query);
                    (search_query, found)
                })
                .await;
            shell
                .update(cx, |shell, cx| {
                    let still_current = shell.project == expected_root
                        && matches!(
                            &shell.panes.search.state,
                            SearchState::Searching { query, .. } if *query == results_query
                        );
                    if still_current {
                        shell.panes.search.state = SearchState::Found(found);
                        cx.notify();
                    }
                })
                .ok();
        });
        self.panes.search.state = SearchState::Searching { query, _task: task };
        cx.notify();
    }

    fn open_line(&mut self, path: SharedString, line: u32, cx: &mut Context<Self>) {
        self.open_at(path, Some(line), cx);
        let top_line = line.saturating_sub(6) as f32;
        self.panes
            .sheet_scroll
            .jump_to(top_line * self.code_style.line_height());
    }

    pub(super) fn open_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.open_at(path, None, cx);
        self.panes.sheet_scroll.jump_to(0.);
    }

    fn open_at(&mut self, path: SharedString, line: Option<u32>, cx: &mut Context<Self>) {
        let diff = self
            .current_changes()
            .into_iter()
            .find(|diff| diff.path == path.as_ref());
        let view = View::open(path.clone(), diff, line, &self.project);
        let target = self.project.join(path.as_ref());
        let target_line = view.line();
        self.panes
            .open_in
            .update(cx, |open_in, _| open_in.aim(target, target_line));
        self.tree.reveal(&path);
        self.panes.view = Some(view);
        self.panes.dock.open_sheet();
        cx.notify();
    }

    fn sheet_actions(cx: &Context<Self>) -> sheet::Actions {
        sheet::Actions {
            open: Self::callback(cx, |shell, path, _, cx| shell.open_file(path, cx)),
            open_line: Self::callback2(cx, |shell, path, line, _, cx| {
                shell.open_line(path, line, cx);
            }),
            folder: Self::callback(cx, |shell, path: SharedString, _, cx| {
                shell.tree.toggle(&path);
                cx.notify();
            }),
            close: Self::action(cx, |shell, _, _| shell.panes.dock.close_sheet()),
            full_screen: Self::action(cx, |shell, _, _| shell.panes.dock.toggle_sheet_full()),
            pick: Self::callback2(cx, |shell, line, extend, _, cx| {
                if let Some(view) = shell.panes.view.as_mut() {
                    view.pick(line, extend);
                }
                cx.notify();
            }),
            side: Self::callback(cx, |shell, side, _, cx| {
                shell.panes.side = side;
                cx.notify();
            }),
            choose_folder: Self::action(cx, |shell, _, cx| shell.choose_folder(cx)),
            undo: Self::callback(cx, |shell, hunk, _, cx| {
                if let Some(View::Diff { diff, .. }) = &shell.panes.view {
                    let diff = diff.clone();
                    shell
                        .panes
                        .git
                        .update(cx, |git, cx| git.undo(diff, hunk, cx));
                }
            }),
            add_to_chat: Self::action(cx, |shell, window, cx| {
                if let Some(lines) = shell.panes.view.as_mut().and_then(View::take_picked) {
                    shell.attachments.push(lines);
                    shell
                        .active_input()
                        .update(cx, |input, cx| input.focus(window, cx));
                }
            }),
        }
    }

    pub(super) fn is_card_visible(&self) -> bool {
        self.panes.dock == RightDock::SessionCard
    }

    pub(super) fn toggle_card(&mut self) {
        if self.current().is_none() {
            return;
        }
        self.panes.dock = if self.is_card_visible() {
            RightDock::Closed
        } else {
            RightDock::SessionCard
        };
    }

    fn toggle_section(&mut self, section: Section) {
        match self
            .panes
            .collapsed_sections
            .iter()
            .position(|&each| each == section)
        {
            Some(index) => {
                self.panes.collapsed_sections.remove(index);
            }
            None => self.panes.collapsed_sections.push(section),
        }
    }

    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.dock.is_terminal_open() {
            self.hide_terminal(window, cx);
        } else {
            self.panes.dock.open_terminal();
            self.panes
                .terminal
                .update(cx, |terminal, cx| terminal.open(window, cx));
        }
        cx.notify();
    }

    fn hide_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panes.dock.close_terminal();
        let input = self.active_input().clone();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn resize_pane(&mut self, cursor: Point<Pixels>, window: &Window) {
        let DragState::Active(drag) = self.panes.drag else {
            return;
        };
        let panel = panel_size(window, self.sidebar_open());
        let max_width = f32::from(panel.width) - MIN_CONTENT_WIDTH - PANE_GAP * 2.;
        match drag.target {
            ResizeTarget::Card => {
                let width = drag.start_size + f32::from(drag.start_pos - cursor.x);
                self.panes.card_width = width.clamp(session::NARROWEST, session::WIDEST);
            }
            ResizeTarget::SheetColumn => {
                let width = drag.start_size + f32::from(drag.start_pos - cursor.x);
                self.panes.dock.unfull_sheet();
                self.panes.column_width =
                    width.clamp(sheet::NARROWEST, max_width.max(sheet::NARROWEST));
            }
            ResizeTarget::TerminalColumn => {
                let width = drag.start_size + f32::from(drag.start_pos - cursor.x);
                self.panes.terminal_width = width.clamp(
                    terminal_panel::NARROWEST,
                    max_width.max(terminal_panel::NARROWEST),
                );
            }
            ResizeTarget::TerminalHeight => {
                let height = drag.start_size + f32::from(drag.start_pos - cursor.y);
                let max_height = f32::from(panel.height) - PANE_GAP * 2. - 160.;
                self.panes.terminal_height = height.clamp(
                    terminal_panel::LOWEST,
                    max_height.max(terminal_panel::LOWEST),
                );
            }
        }
    }

    fn resize_handle(
        target: ResizeTarget,
        start_size: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (id, is_row) = match target {
            ResizeTarget::Card => ("card-edge", false),
            ResizeTarget::SheetColumn | ResizeTarget::TerminalColumn => ("column-edge", false),
            ResizeTarget::TerminalHeight => ("terminal-edge", true),
        };
        let strip = if is_row {
            div()
                .id(id)
                .h(px(PANE_GAP))
                .w_full()
                .flex_none()
                .cursor_row_resize()
        } else {
            div()
                .id(id)
                .w(px(RESIZE_HANDLE_WIDTH))
                .flex_none()
                .cursor_col_resize()
        };
        strip.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                let start_pos = if is_row {
                    event.position.y
                } else {
                    event.position.x
                };
                shell.panes.drag = DragState::Active(ResizeDrag {
                    target,
                    start_pos,
                    start_size,
                });
                cx.stop_propagation();
            }),
        )
    }

    fn anchored_pane(
        target: ResizeTarget,
        width: f32,
        target_right: f32,
        progress: f32,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .occlude()
            .absolute()
            .opacity(progress)
            .right(px(target_right - 24. * (1. - progress)))
            .w(px(width + RESIZE_HANDLE_WIDTH))
            .flex()
            .child(Self::resize_handle(target, width, cx))
            .child(div().flex_1().min_w_0().flex().flex_col().child(content))
    }

    fn right_column(
        &self,
        width: f32,
        progress: f32,
        panes: ColumnContent,
        changes: &[&'static Diff],
        cx: &Context<Self>,
    ) -> Div {
        let has_sheet = panes.has_sheet();
        let has_terminal = panes.has_terminal();
        let sheet_view = has_sheet.then(|| {
            div().flex_1().min_h_0().child(sheet(
                Contents {
                    side: self.panes.side,
                    git: &self.panes.git,
                    changed: self.panes.git.read(cx).count(),
                    view: self.panes.view.as_ref(),
                    rows: self.tree.rows(),
                    changes,
                    search: &self.panes.search.input,
                    search_state: self.search_state(),
                    scroll: &self.panes.sheet_scroll,
                    width,
                    full: panes.is_full_sheet(),
                },
                self.panes.open_in.clone(),
                &self.code_style,
                &Self::sheet_actions(cx),
            ))
        });
        let terminal_view = has_terminal.then(|| {
            let container = if has_sheet {
                div().h(px(self.panes.terminal_height)).flex_none()
            } else {
                div().flex_1().min_h_0()
            };
            container.child(self.panes.terminal.clone())
        });
        let column_target = if has_sheet {
            ResizeTarget::SheetColumn
        } else {
            ResizeTarget::TerminalColumn
        };
        Self::anchored_pane(
            column_target,
            width,
            PANE_GAP,
            progress,
            div()
                .size_full()
                .flex()
                .flex_col()
                .children(sheet_view)
                .when(matches!(panes, ColumnContent::Both(_)), |column| {
                    column.child(Self::resize_handle(
                        ResizeTarget::TerminalHeight,
                        self.panes.terminal_height,
                        cx,
                    ))
                })
                .children(terminal_view),
            cx,
        )
        .top(px(PANE_GAP))
        .bottom(px(PANE_GAP))
    }

    pub(super) fn wrap_with_panes(
        &mut self,
        content: AnyElement,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let in_thread = self.current().is_some();
        if !in_thread {
            self.panes.card_motion = Presence::new(false);
        }
        self.panes
            .card_motion
            .set_visible(in_thread && self.is_card_visible());
        let column_visible = if let RightDock::Column(content) = self.panes.dock {
            self.panes.last_column = content;
            true
        } else {
            false
        };
        self.panes.column_motion.set_visible(column_visible);
        let card_progress = self.panes.card_motion.progress(window);
        let column_progress = self.panes.column_motion.progress(window);
        let changes = self.current_changes();
        let panel_width = f32::from(panel_size(window, self.sidebar_open()).width);
        let last_column = self.panes.last_column;
        let preferred_and_min = if last_column.has_sheet() {
            (self.panes.column_width, sheet::NARROWEST)
        } else {
            (self.panes.terminal_width, terminal_panel::NARROWEST)
        };
        let col_width = column_width(panel_width, preferred_and_min, last_column.is_full_sheet());
        let covered_right = ((col_width + PANE_GAP * 2.) * column_progress)
            .max((self.panes.card_width + 24.) * card_progress);
        let (left_inset, right_inset) =
            content_insets(panel_width, max_content_width(self.place()), covered_right);
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .size_full()
                    .pl(px(left_inset))
                    .pr(px(right_inset))
                    .child(content),
            )
            .when(card_progress > 0., |container| {
                container.child(self.session_card(card_progress, &changes, cx))
            })
            .when(column_progress > 0., |container| {
                container.child(self.right_column(
                    col_width,
                    column_progress,
                    last_column,
                    &changes,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn session_facts(&self, cx: &Context<Self>) -> session::Facts {
        let environment = self.environment.read(cx);
        let thread = self.current();
        let workspace = thread.map_or_else(
            || environment.workspace_target(),
            |thread| thread.workspace.clone(),
        );
        let defaults = thread.map_or(self.defaults, |thread| thread.defaults);
        session::Facts {
            project: workspace.project_label(),
            worktree: workspace.worktree_label(),
            model: defaults.model,
            effort: defaults.effort(),
            access: defaults.access,
        }
    }

    fn session_card(&self, progress: f32, changes: &[&'static Diff], cx: &Context<Self>) -> Div {
        let actions = session::Actions {
            open: Self::callback(cx, |shell, path, _, cx| shell.open_file(path, cx)),
            view_code: Self::action(cx, |shell, _, _| shell.panes.dock.open_sheet()),
            toggle: Self::callback(cx, |shell, section, _, cx| {
                shell.toggle_section(section);
                cx.notify();
            }),
        };
        Self::anchored_pane(
            ResizeTarget::Card,
            self.panes.card_width,
            12.,
            progress,
            session::card(
                &session::Contents {
                    changes,
                    context_used: self.current().and_then(|thread| thread.context.fraction()),
                    hidden: &self.panes.collapsed_sections,
                    facts: self.session_facts(cx),
                },
                &actions,
            ),
            cx,
        )
        .top(px(12.))
    }
}

pub(super) const FRAME_MARGIN: f32 = 8.;

pub(super) fn panel_origin(sidebar_open: bool) -> Point<Pixels> {
    let left = if sidebar_open {
        sidebar::WIDTH
    } else {
        FRAME_MARGIN
    };
    gpui::point(px(left), px(title_bar::HEIGHT))
}

pub(super) fn panel_size(window: &Window, sidebar_open: bool) -> Size<Pixels> {
    let viewport = window.viewport_size();
    let origin = panel_origin(sidebar_open);
    size(
        viewport.width - origin.x - px(FRAME_MARGIN),
        viewport.height - origin.y - px(FRAME_MARGIN),
    )
}

fn max_content_width(place: Place) -> f32 {
    match place {
        Place::PullRequests | Place::PullRequest(_) => f32::INFINITY,
        Place::Home => crate::home::MAX_PANEL_WIDTH,
        Place::Settings | Place::Thread(_) => MAX_CONVERSATION_WIDTH,
    }
}

fn content_insets(panel_width: f32, max_width: f32, covered_right: f32) -> (f32, f32) {
    let centered_margin = ((panel_width - max_width) / 2.).max(0.);
    if panel_width - covered_right < MIN_CONTENT_WIDTH {
        return (centered_margin, centered_margin);
    }
    let right_inset = covered_right.max(centered_margin);
    let left_inset = centered_margin
        .min(panel_width - right_inset - MIN_CONTENT_WIDTH)
        .max(0.);
    (left_inset, right_inset)
}

fn column_width(panel_width: f32, (preferred, min_width): (f32, f32), full_width: bool) -> f32 {
    let beside_width = preferred.min(panel_width - MIN_CONTENT_WIDTH - PANE_GAP * 2.);
    if full_width || beside_width < min_width {
        panel_width - PANE_GAP * 2.
    } else {
        beside_width
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_keeps_left_edge_while_pane_opens() {
        let panel_width = 1600.;
        let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, 0.);
        assert_eq!((left, right), (416., 416.));
        for covered in [200., 416., 560., 704.] {
            let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, covered);
            assert_eq!(left, 416.);
            assert_eq!(right, covered.max(416.));
        }
    }

    #[test]
    fn conversation_shifts_left_only_at_minimum_readable_width() {
        let panel_width = 1400.;
        let (left, right) = content_insets(panel_width, MAX_CONVERSATION_WIDTH, 800.);
        assert_eq!(right, 800.);
        assert_eq!(left, 120.);
        assert_eq!(panel_width - left - right, MIN_CONTENT_WIDTH);
    }

    #[test]
    fn oversized_pane_overlays_centered_conversation() {
        assert_eq!(
            content_insets(900., MAX_CONVERSATION_WIDTH, 500.),
            (66., 66.)
        );
    }

    #[test]
    fn pull_request_pages_fill_panel_while_conversation_centers() {
        assert_eq!(
            content_insets(1600., max_content_width(Place::PullRequests), 0.),
            (0., 0.)
        );
        assert_eq!(
            content_insets(1600., max_content_width(Place::Settings), 0.),
            (416., 416.)
        );
    }

    #[test]
    fn home_screen_allows_full_composer_width_with_padding() {
        let panel_width = 1600.;
        let (left, right) = content_insets(panel_width, max_content_width(Place::Home), 0.);
        assert_eq!(panel_width - left - right, crate::home::MAX_PANEL_WIDTH);
    }

    #[test]
    fn column_fills_panel_when_fullscreen_or_too_narrow_beside_conversation() {
        let panel_width = 1600.;
        let preferred = (700., sheet::NARROWEST);
        assert_eq!(column_width(panel_width, preferred, false), 700.);
        assert_eq!(
            column_width(panel_width, preferred, true),
            panel_width - PANE_GAP * 2.
        );
        let narrow = MIN_CONTENT_WIDTH + PANE_GAP * 2. + sheet::NARROWEST - 1.;
        assert_eq!(
            column_width(narrow, preferred, false),
            narrow - PANE_GAP * 2.
        );
    }
}
