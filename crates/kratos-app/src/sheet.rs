//! The code sheet: a wide pane of glass over a thread with the project's files on the left and, on the right, the
//! file picked, as the diff of the thread's changes to it if it has any and as the whole file otherwise, with a button
//! that opens it in the user's own editor.

use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, App, Context, Div, Entity, HighlightStyle,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Window, anchored, deferred, div, point, px,
    rgba,
};
use gpui_base::{Textarea, input::TextareaState};

use crate::{
    agent::OpenFile,
    assets::Icon,
    attached,
    code::{CodeStyle, Columns},
    diff::{self, Diff, Hooks, UndoHunk},
    editors::{self, Editor},
    file_icon::FileIcon,
    frost::frosted,
    git_tab::GitTab,
    motion::Glide,
    notice::{notice, notice_button},
    search::Results,
    theme,
    tree::Row,
};

const HEADER: f32 = 46.;
const RADIUS: f32 = 14.;
const BUTTON: f32 = 28.;
/// The file list's width at most and at least; between them it takes a share of the sheet.
const TREE_WIDTH: f32 = 250.;
const TREE_NARROWEST: f32 = 170.;
/// The wash behind a search's match, and behind the line it found in an open file.
const FOUND: u32 = 0xFFD86B40;
const FOUND_LINE: u32 = 0xFFD86B1A;
/// The sheet's width at first, and the narrowest it can be dragged to. It is never wider than the thread.
pub(crate) const WIDTH: f32 = 900.;
pub(crate) const NARROWEST: f32 = 520.;
/// The longest file shown whole; past it, the rest is left out.
const MOST_LINES: usize = 3000;
/// The biggest file read at all. A bigger one would stall the window to read, and is rarely code.
const MOST_BYTES: u64 = 4 * 1024 * 1024;

/// Why a file can't be shown, said as a notice: a title and what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Unreadable {
    pub(crate) title: &'static str,
    pub(crate) detail: SharedString,
}

/// The file the sheet shows.
pub(crate) enum View {
    Diff {
        diff: Diff,
        picked: Option<(u32, u32)>,
        /// Whether each hunk can be put back, as a diff of changes not yet committed can.
        undoable: bool,
    },
    File {
        path: SharedString,
        /// The file's lines, or why it could not be read.
        lines: Result<Vec<SharedString>, Unreadable>,
        /// The line a search found, shown picked out, counted from one.
        found: Option<u32>,
        /// The lines picked to add to the chat: where the pick started and where it reaches.
        picked: Option<(u32, u32)>,
    },
}

impl View {
    /// The diff if the file has changes, and the file read from `project` otherwise. A line a search `found` always
    /// opens the file itself, at that line.
    pub(crate) fn open(
        path: SharedString,
        diff: Option<&'static Diff>,
        found: Option<u32>,
        project: &Path,
    ) -> Self {
        if let (Some(diff), None) = (diff, found) {
            return Self::diff(diff.clone(), false);
        }
        let lines = read(&project.join(path.as_ref()), &path);
        Self::File {
            path,
            lines,
            found,
            picked: None,
        }
    }

    pub(crate) fn diff(diff: Diff, undoable: bool) -> Self {
        Self::Diff {
            diff,
            picked: None,
            undoable,
        }
    }

    fn picked_mut(&mut self) -> &mut Option<(u32, u32)> {
        match self {
            Self::Diff { picked, .. } | Self::File { picked, .. } => picked,
        }
    }

    /// Picks `line`, or stretches the pick to it when `extend` and a pick is already made.
    pub(crate) fn pick(&mut self, line: u32, extend: bool) {
        let picked = self.picked_mut();
        *picked = match (*picked, extend) {
            (Some((from, _)), true) => Some((from, line)),
            _ => Some((line, line)),
        };
    }

    /// The picked lines, first to last.
    fn picked(&self) -> Option<(u32, u32)> {
        let (Self::Diff { picked, .. } | Self::File { picked, .. }) = self;
        picked.map(|(from, to)| (from.min(to), from.max(to)))
    }

    /// Takes the pick as a reference to its lines, for the chat.
    pub(crate) fn take_picked(&mut self) -> Option<SharedString> {
        let (first, last) = self.picked()?;
        let path = self.path();
        *self.picked_mut() = None;
        Some(attached::lines(&path, first, last))
    }

    pub(crate) fn path(&self) -> SharedString {
        match self {
            Self::Diff { diff, .. } => diff.path.to_string().into(),
            Self::File { path, .. } => path.clone(),
        }
    }

    /// The line an editor should open at: the first change, the line a search found, or the top.
    pub(crate) fn line(&self) -> u32 {
        match self {
            Self::Diff { diff, .. } => diff.first_change(),
            Self::File { found, .. } => found.unwrap_or(1),
        }
    }
}

/// Something a button does.
pub(crate) type Action = Rc<dyn Fn(&mut Window, &mut App)>;

/// Opening a file at a line.
pub(crate) type OpenLine = Rc<dyn Fn(SharedString, u32, &mut Window, &mut App)>;

/// Picking a line, or stretching the pick to it when Shift is held.
pub(crate) type PickLine = Rc<dyn Fn(u32, bool, &mut Window, &mut App)>;

/// Showing the list `Side` names at the sheet's side.
pub(crate) type PickSide = Rc<dyn Fn(Side, &mut Window, &mut App)>;

/// Which list the sheet's side shows: the project's files, or what git sees changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Side {
    #[default]
    Files,
    Changes,
}

/// What the sheet's parts do: open a file, open one at a line a search found, open or close a folder, close the sheet,
/// pick lines and add them to the chat, switch the side's list, and undo a hunk of the diff shown.
pub(crate) struct Actions {
    pub(crate) open: OpenFile,
    pub(crate) open_line: OpenLine,
    pub(crate) folder: OpenFile,
    pub(crate) close: Action,
    /// Makes the sheet cover the whole panel, or puts it back beside the conversation.
    pub(crate) full_screen: Action,
    pub(crate) pick: PickLine,
    pub(crate) add_to_chat: Action,
    pub(crate) side: PickSide,
    pub(crate) undo: UndoHunk,
    pub(crate) choose_folder: Action,
}

/// Where the project search stands.
#[derive(Clone, Copy)]
pub(crate) enum Searched<'a> {
    /// The box is empty, so the tree shows.
    Idle,
    /// A query is waiting on its search.
    Searching,
    Found(&'a Results),
}

/// What the sheet shows: the file picked, if any, the list at its side, the tree's rows, the files the thread changed,
/// the search box and what it found, the Changes tab and how many files git sees changed, and how wide the sheet is.
pub(crate) struct Contents<'a> {
    pub(crate) side: Side,
    pub(crate) git: &'a Entity<GitTab>,
    pub(crate) changed: Option<usize>,
    pub(crate) view: Option<&'a View>,
    pub(crate) rows: Vec<Row>,
    pub(crate) changes: &'a [&'static Diff],
    pub(crate) search: &'a Entity<TextareaState>,
    pub(crate) search_state: Searched<'a>,
    pub(crate) scroll: &'a Glide,
    pub(crate) width: f32,
    /// The sheet covers the whole panel.
    pub(crate) full: bool,
}

pub(crate) fn sheet(
    contents: Contents,
    open_in: Entity<OpenIn>,
    style: &CodeStyle,
    actions: &Actions,
) -> impl IntoElement {
    let selected = contents.view.map(View::path);
    frosted(
        RADIUS,
        div()
            .size_full()
            .flex()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(theme::glass_rim())
            .bg(style.surface.unwrap_or(theme::floating().into()))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::Hsla::black().opacity(0.4),
                offset: point(px(0.), px(18.)),
                blur_radius: px(48.),
                spread_radius: px(0.),
                inset: false,
            }])
            .overflow_hidden()
            .child(side(&contents, selected, actions))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(header(contents.view, contents.full, open_in, actions))
                    .child(match contents.view {
                        Some(view) => body(view, style, contents.scroll, actions),
                        None => empty(),
                    }),
            ),
    )
}

/// The tree's width in a sheet `width` wide: a share of it, within bounds.
fn tree_width(width: f32) -> f32 {
    (width * 0.28).clamp(TREE_NARROWEST, TREE_WIDTH)
}

/// The sheet's left side: the Files and Changes tabs over the list the tab chosen shows.
fn side(contents: &Contents, selected: Option<SharedString>, actions: &Actions) -> Div {
    div()
        .w(px(tree_width(contents.width)))
        .flex_none()
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(theme::ink(0.06))
        .child(tabs(contents.side, contents.changed, actions))
        .child(match contents.side {
            Side::Files => files(contents, selected, actions).into_any_element(),
            Side::Changes => div()
                .flex_1()
                .min_h_0()
                .child(contents.git.clone())
                .into_any_element(),
        })
}

fn tabs(chosen: Side, changed: Option<usize>, actions: &Actions) -> Div {
    let tab = |side: Side, label: &'static str, count: Option<usize>| {
        let pick = actions.side.clone();
        let current = side == chosen;
        div()
            .id(label)
            .h_full()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_b_2()
            .border_color(if current {
                theme::text()
            } else {
                gpui::transparent_black().into()
            })
            .text_color(if current {
                theme::text()
            } else {
                theme::text_muted()
            })
            .cursor_pointer()
            .hover(|style| style.text_color(theme::text()))
            .on_click(move |_, window, cx| pick(side, window, cx))
            .child(label)
            .children(count.filter(|&count| count > 0).map(|count| {
                div()
                    .px(px(6.))
                    .rounded(px(8.))
                    .bg(theme::on_glass())
                    .text_size(px(11.))
                    .text_color(theme::text_muted())
                    .child(count.to_string())
            }))
    };
    div()
        .h(px(HEADER))
        .flex_none()
        .px(px(8.))
        .flex()
        .gap(px(4.))
        .border_b_1()
        .border_color(theme::ink(0.06))
        .text_size(px(12.5))
        .child(tab(Side::Files, "Files", None))
        .child(tab(Side::Changes, "Changes", changed))
}

/// The search box over the project's files, or, while it holds a query, what the search found.
fn files(contents: &Contents, selected: Option<SharedString>, actions: &Actions) -> Div {
    let mut list = div()
        .id("files")
        .flex_1()
        .min_h_0()
        .px(px(6.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .map(|list| match contents.search_state {
            Searched::Idle if contents.rows.is_empty() => list.child(
                notice(
                    "No files to show",
                    "The project folder is empty or missing. Pick the folder you want to work in.",
                )
                .child(notice_button(
                    "choose-folder",
                    "Choose a folder",
                    actions.choose_folder.clone(),
                )),
            ),
            Searched::Idle => {
                list.children(tree(&contents.rows, contents.changes, selected, actions))
            }
            Searched::Searching => list.child(note("Searching…")),
            Searched::Found(results) => list.children(found(results, actions)),
        });
    list.style().restrict_scroll_to_axis = Some(true);
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(44.))
                .flex_none()
                .px(px(10.))
                .flex()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(px(30.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .rounded(px(8.))
                        .bg(theme::on_glass())
                        .text_size(px(12.5))
                        .child(Icon::SEARCH.render(13., theme::text_muted()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Textarea::new(contents.search)),
                        ),
                ),
        )
        .child(list)
}

/// The tree's rows, with the files the thread changed showing their counts.
fn tree(
    rows: &[Row],
    changes: &[&'static Diff],
    selected: Option<SharedString>,
    actions: &Actions,
) -> Vec<AnyElement> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            let change = changes.iter().find(|diff| diff.path == row.path.as_ref());
            let is_selected = selected.as_ref() == Some(&row.path);
            let action = if row.folder {
                actions.folder.clone()
            } else {
                actions.open.clone()
            };
            let path = row.path.clone();
            let icon = if row.folder {
                FileIcon::folder(&row.name, row.open)
            } else {
                FileIcon::file(&row.name)
            };
            list_row(("file", index), is_selected)
                .pl(px(10. + row.depth as f32 * 14.))
                .on_click(move |_, window, cx| action(path.clone(), window, cx))
                .child(icon.render(15.))
                .child(
                    name(row.name.clone())
                        .when(change.is_some(), |name| name.text_color(theme::text())),
                )
                .children(change.map(|diff| diff::counts(diff).text_size(px(11.))))
                .into_any_element()
        })
        .collect()
}

/// What a search found: files by name, then lines of code, each line under its file's name.
fn found(results: &Results, actions: &Actions) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    if results.files.is_empty() && results.lines.is_empty() {
        rows.push(
            notice(
                "No matches",
                "Search looks through file names and the lines inside files. Try fewer letters or another word.",
            )
            .into_any_element(),
        );
    }
    if !results.files.is_empty() {
        rows.push(note("Files").into_any_element());
    }
    for (index, path) in results.files.iter().enumerate() {
        let open = actions.open.clone();
        let target = path.clone();
        let file = path.rsplit('/').next().unwrap_or(path).to_owned();
        rows.push(
            list_row(("found-file", index), false)
                .pl(px(10.))
                .on_click(move |_, window, cx| open(target.clone(), window, cx))
                .child(FileIcon::file(&file).render(15.))
                .child(name(file.into()))
                .into_any_element(),
        );
    }
    if !results.lines.is_empty() {
        rows.push(note("In code").into_any_element());
    }
    let mut last_path: Option<&SharedString> = None;
    for (index, hit) in results.lines.iter().enumerate() {
        if last_path != Some(&hit.path) {
            last_path = Some(&hit.path);
            let file = hit.path.rsplit('/').next().unwrap_or(&hit.path).to_owned();
            rows.push(
                div()
                    .h(px(24.))
                    .mt(px(4.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(px(12.))
                    .text_color(theme::text_soft())
                    .child(FileIcon::file(&file).render(13.))
                    .child(name(hit.path.clone()))
                    .into_any_element(),
            );
        }
        let open_line = actions.open_line.clone();
        let (path, line) = (hit.path.clone(), hit.line);
        rows.push(
            list_row(("found-line", index), false)
                .pl(px(14.))
                .on_click(move |_, window, cx| open_line(path.clone(), line, window, cx))
                .child(
                    div()
                        .w(px(28.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.))
                        .text_color(theme::text_faint())
                        .child(hit.line.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.5))
                        .child(StyledText::new(hit.text.clone()).with_highlights([(
                            hit.range.clone(),
                            HighlightStyle {
                                color: Some(theme::text().into()),
                                background_color: Some(rgba(FOUND).into()),
                                ..HighlightStyle::default()
                            },
                        )])),
                )
                .into_any_element(),
        );
    }
    rows
}

/// A row of the file list: clickable, lit under the pointer and when it is the file shown.
pub(crate) fn list_row(id: impl Into<gpui::ElementId>, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .flex_none()
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(6.))
        .text_size(px(12.5))
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_soft()
        })
        .when(selected, |row| row.bg(theme::hover()))
        .hover(|style| style.bg(theme::hover()))
        .cursor_pointer()
}

/// A name that ends short of the row's end rather than running past it. It gives way in the middle, so a cut name
/// still shows its extension.
pub(crate) fn name(text: SharedString) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(text)
}

/// A small heading in the list.
pub(crate) fn note(text: &'static str) -> Div {
    div()
        .h(px(26.))
        .mt(px(4.))
        .px(px(10.))
        .flex()
        .items_center()
        .text_size(px(11.5))
        .text_color(theme::text_muted())
        .child(text)
}

/// Before a file is picked.
fn empty() -> AnyElement {
    notice(
        "No file open",
        "Pick a file from the list, or search for one, to read it here.",
    )
    .into_any_element()
}

/// The first lines of the file at `full`, called `path` when saying why it can't be read.
fn read(full: &Path, path: &str) -> Result<Vec<SharedString>, Unreadable> {
    let size = fs::metadata(full)
        .map_err(|error| unreadable(&error, path))?
        .len();
    if size > MOST_BYTES {
        return Err(Unreadable {
            title: "Too large to show",
            detail: format!(
                "{path} is {:.1} MB. Open it in your editor instead.",
                size as f64 / (1024. * 1024.)
            )
            .into(),
        });
    }
    let text = fs::read_to_string(full).map_err(|error| unreadable(&error, path))?;
    Ok(text
        .lines()
        .take(MOST_LINES)
        .map(|line| line.to_owned().into())
        .collect())
}

fn unreadable(error: &std::io::Error, path: &str) -> Unreadable {
    match error.kind() {
        std::io::ErrorKind::NotFound => Unreadable {
            title: "File not found",
            detail: format!("{path} was moved or deleted after the list was read.").into(),
        },
        std::io::ErrorKind::InvalidData => Unreadable {
            title: "Not a text file",
            detail: format!(
                "{path} isn't text, so it can't be shown here. Open it in your editor instead."
            )
            .into(),
        },
        _ => Unreadable {
            title: "Couldn't open this file",
            detail: format!("{path}: {error}").into(),
        },
    }
}

/// The diff or the file: the gutter stays put while the code scrolls sideways under long lines, and both scroll up and
/// down together.
fn body(view: &View, style: &CodeStyle, scroll: &Glide, actions: &Actions) -> AnyElement {
    let columns = match view {
        View::Diff { diff, undoable, .. } => {
            let hooks = Hooks {
                picked: view.picked(),
                pick: actions.pick.clone(),
                undo: undoable.then(|| actions.undo.clone()),
            };
            diff::body(diff, style, Some(&hooks))
        }
        View::File {
            lines: Ok(lines),
            found,
            ..
        } => file(lines, (*found, view.picked()), style, actions.pick.clone()),
        View::File {
            lines: Err(why), ..
        } => {
            return notice(why.title, why.detail.clone()).into_any_element();
        }
    };
    scroll
        .over(columns.scrolling(&scroll.handle))
        .into_any_element()
}

fn header(
    view: Option<&View>,
    full: bool,
    open_in: Entity<OpenIn>,
    actions: &Actions,
) -> impl IntoElement {
    let close = actions.close.clone();
    let full_screen = actions.full_screen.clone();
    let resize = if full { Icon::MINIMIZE } else { Icon::MAXIMIZE };
    div()
        .h(px(HEADER))
        .flex_none()
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .border_b_1()
        .border_color(theme::ink(0.06))
        .text_size(px(12.5))
        .children(view.map(|view| title(view, open_in, actions)))
        .when(view.is_none(), |header| header.child(div().flex_1()))
        .child(
            icon_button("full-screen-sheet", resize)
                .on_click(move |_, window, cx| full_screen(window, cx)),
        )
        .child(icon_button("close-sheet", Icon::X).on_click(move |_, window, cx| close(window, cx)))
}

/// The file's name and its changes, and the button that opens it in an editor.
fn title(view: &View, open_in: Entity<OpenIn>, actions: &Actions) -> Div {
    let path = view.path();
    let (folder, file) = path.rsplit_once('/').unwrap_or(("", &path));
    let (folder, file) = (folder.to_owned(), file.to_owned());
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(FileIcon::file(&file).render(15.))
        .child(
            div()
                .flex()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                // When the sheet is narrow the folder gives way, and the file's name stays whole.
                .when(!folder.is_empty(), |name| {
                    name.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .text_color(theme::text_muted())
                            .child(format!("{folder}/")),
                    )
                })
                .child(div().flex_none().text_color(theme::text()).child(file)),
        )
        .map(|title| match view {
            View::Diff { diff, .. } => title.child(diff::counts(diff)),
            View::File { .. } => title.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme::text_faint())
                    .child("No changes"),
            ),
        })
        .child(div().flex_1())
        .children(
            view.picked()
                .map(|lines| add_to_chat(lines, actions.add_to_chat.clone())),
        )
        .child(open_in)
}

/// The button that sends the picked lines to the composer as a chip.
fn add_to_chat((first, last): (u32, u32), add: Action) -> impl IntoElement {
    let lines = if first == last {
        format!("Line {first}")
    } else {
        format!("Lines {first}-{last}")
    };
    div()
        .id("add-to-chat")
        .h(px(BUTTON))
        .px(px(10.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .rounded(px(7.))
        .bg(theme::on_glass())
        .text_color(theme::text())
        .hover(|style| style.bg(theme::hover()))
        .on_click(move |_, window, cx| add(window, cx))
        .child(Icon::PLUS.render(12., theme::text_muted()))
        .child("Add to chat")
        .child(div().text_color(theme::text_faint()).child(lines))
}

fn icon_button(id: &'static str, icon: Icon) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(BUTTON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .hover(|style| style.bg(theme::hover()))
        .child(icon.render(14., theme::text_muted()))
}

/// The whole file, numbered and colored, with the line a search found and the lines picked for the chat picked out.
/// A click on a line's number picks it, and Shift+click stretches the pick.
fn file(
    lines: &[SharedString],
    (found, picked): (Option<u32>, Option<(u32, u32)>),
    style: &CodeStyle,
    pick: PickLine,
) -> Columns {
    let height = px(style.line_height());
    lines
        .iter()
        .enumerate()
        .fold(Columns::new(style), |columns, (index, line)| {
            let number = index as u32 + 1;
            let wash = if picked.is_some_and(|(first, last)| (first..=last).contains(&number)) {
                Some(theme::with_alpha(theme::accent(), 0.16))
            } else {
                (found == Some(number)).then(|| rgba(FOUND_LINE))
            };
            let pick = pick.clone();
            columns.row(
                div()
                    .h(height)
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when_some(wash, |gutter, wash| gutter.bg(wash))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        pick(number, event.modifiers.shift, window, cx);
                    })
                    .child(diff::line_number(Some(number), style)),
                div()
                    .h(height)
                    .flex()
                    .items_center()
                    .when_some(wash, |code, wash| code.bg(wash))
                    .pl(px(12.))
                    .pr(px(16.))
                    .text_color(style.plain)
                    .whitespace_nowrap()
                    .child(style.line(line, None)),
            )
        })
}

/// An editor's mark, in the text color.
fn mark(editor: Editor) -> impl IntoElement {
    editor.mark().render(13., theme::text())
}

/// The button that opens the panel's file in an editor, with a list of the editors installed here to pick from.
pub(crate) struct OpenIn {
    editors: Vec<Editor>,
    chosen: usize,
    open: bool,
    /// The file and line to open, from the panel.
    target: Option<(PathBuf, u32)>,
}

impl OpenIn {
    pub(crate) fn new() -> Self {
        Self {
            editors: editors::installed(),
            chosen: 0,
            open: false,
            target: None,
        }
    }

    pub(crate) fn aim(&mut self, path: PathBuf, line: u32) {
        self.target = Some((path, line));
    }

    fn launch(&self, editor: Editor, cx: &App) {
        if let Some((path, line)) = &self.target {
            cx.open_url(&editor.link(path, *line));
        }
    }
}

impl Render for OpenIn {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(&editor) = self.editors.get(self.chosen) else {
            return div();
        };
        let open = div()
            .id("open-in")
            .h_full()
            .px(px(10.))
            .flex()
            .items_center()
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.launch(editor, cx)))
            .gap(px(7.))
            .child(mark(editor))
            .child(format!("Open in {}", editor.name()));
        let pick = div()
            .id("pick-editor")
            .h_full()
            .px(px(6.))
            .flex()
            .items_center()
            .border_l_1()
            .border_color(theme::ink(0.08))
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open = !this.open;
                cx.notify();
            }))
            .child(Icon::CHEVRON_DOWN.render(12., theme::text_muted()));
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .h(px(BUTTON))
                    .flex()
                    .rounded(px(7.))
                    .bg(theme::on_glass())
                    .overflow_hidden()
                    .text_size(px(12.))
                    .text_color(theme::text_soft())
                    .child(open)
                    .when(self.editors.len() > 1, |button| button.child(pick)),
            )
            // The menu hangs from the button's right end, outside its clipped corners.
            .when(self.open, |button| {
                button.child(div().absolute().top_0().right_0().child(self.menu(cx)))
            })
    }
}

impl OpenIn {
    /// The editors installed here; picking one opens the file in it and makes it the button's editor.
    fn menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = self.editors.iter().enumerate().map(|(index, &editor)| {
            div()
                .id(("editor", index))
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .hover(|style| style.bg(theme::hover()))
                .gap(px(8.))
                .when(index == self.chosen, |item| item.text_color(theme::text()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chosen = index;
                    this.open = false;
                    this.launch(editor, cx);
                    cx.notify();
                }))
                .child(mark(editor))
                .child(editor.name())
        });
        deferred(
            anchored()
                .position_mode(AnchoredPositionMode::Local)
                .anchor(Anchor::TopRight)
                .position(point(px(0.), px(BUTTON + 6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .id("editor-menu")
                        .occlude()
                        .w(px(160.))
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(theme::glass_rim())
                        .bg(theme::surface(1.))
                        .text_size(px(12.5))
                        .text_color(theme::text_soft())
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.open = false;
                            cx.notify();
                        }))
                        .children(items),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picked_lines_become_one_reference_in_order_and_the_pick_clears() {
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("main.rs"), "a\nb\nc\nd\ne\n").unwrap();
        let mut view = View::open("main.rs".into(), None, None, project.path());
        view.pick(4, false);
        view.pick(2, true);
        assert_eq!(view.picked(), Some((2, 4)), "Shift+click above the pick");
        assert_eq!(view.take_picked(), Some("main.rs:2-4".into()));
        assert_eq!(view.picked(), None);
        view.pick(3, true);
        assert_eq!(
            view.take_picked(),
            Some("main.rs:3".into()),
            "Shift+click with no pick picks one line"
        );
    }

    #[test]
    fn lines_picked_in_a_diff_name_the_new_files_lines() {
        let mut view = View::diff(diff::SAMPLE, true);
        view.pick(43, false);
        view.pick(44, true);
        assert_eq!(
            view.take_picked(),
            Some("crates/kratos-app/src/sidebar.rs:43-44".into())
        );
    }

    #[test]
    fn a_file_that_cant_be_shown_says_why_and_what_to_do() {
        let folder = tempfile::tempdir().expect("temp folder");
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("big.log"), vec![b'a'; MOST_BYTES as usize + 1]).unwrap();
        std::fs::write(at("logo.png"), [0x89, b'P', b'N', b'G', 0xff, 0xfe, 0x00]).unwrap();
        std::fs::write(
            at("main.rs"),
            "fn main() {}
",
        )
        .unwrap();
        let title = |name: &str| read(&at(name), name).map(|_| ()).map_err(|why| why.title);
        assert_eq!(title("big.log"), Err("Too large to show"));
        assert_eq!(title("logo.png"), Err("Not a text file"));
        assert_eq!(title("gone.rs"), Err("File not found"));
        assert_eq!(
            read(&at("main.rs"), "main.rs"),
            Ok(vec!["fn main() {}".into()])
        );
    }
}
