//! An edit's diff: each changed stretch of the file with a few lines around it, the old and new line numbers, removed
//! lines over a red wash and added ones over a green wash, and, where a line was changed rather than replaced, the
//! changed part picked out more strongly.

use std::{borrow::Cow, ops::Range, rc::Rc};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Hsla, InteractiveElement, MouseButton, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, Window, div, px, rgba,
};

use crate::{
    code::{CodeStyle, Columns},
    sheet::PickLine,
    theme,
};

const NUMBER_WIDTH: f32 = 38.;
const SIGN_WIDTH: f32 = 18.;
/// The gutter: the edge bar, two columns of numbers and the sign.
const GUTTER: f32 = 2. + NUMBER_WIDTH * 2. + SIGN_WIDTH;

/// The edit to one file. Borrowed for the sample built into the app, owned for one read from git.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Diff {
    pub(crate) path: Cow<'static, str>,
    pub(crate) hunks: Cow<'static, [Hunk]>,
}

/// One changed stretch of the file, starting at these line numbers in the old file and the new one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hunk {
    pub(crate) old_start: u32,
    pub(crate) new_start: u32,
    pub(crate) lines: Cow<'static, [Line]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Same(Cow<'static, str>),
    Removed(Cow<'static, str>),
    Added(Cow<'static, str>),
}

impl Diff {
    /// Lines added and lines removed.
    pub(crate) fn counts(&self) -> (usize, usize) {
        let lines = || self.hunks.iter().flat_map(|hunk| hunk.lines.iter());
        (
            lines()
                .filter(|line| matches!(line, Line::Added(_)))
                .count(),
            lines()
                .filter(|line| matches!(line, Line::Removed(_)))
                .count(),
        )
    }

    /// The line of the new file where the first change is, to open an editor at.
    pub(crate) fn first_change(&self) -> u32 {
        let Some(hunk) = self.hunks.first() else {
            return 1;
        };
        let before = hunk
            .lines
            .iter()
            .take_while(|line| matches!(line, Line::Same(_)))
            .count();
        hunk.new_start + before as u32
    }
}

impl Hunk {
    /// How many lines of the old file the hunk covers.
    fn old_length(&self) -> u32 {
        self.lines
            .iter()
            .filter(|line| !matches!(line, Line::Added(_)))
            .count() as u32
    }

    fn new_length(&self) -> u32 {
        self.lines
            .iter()
            .filter(|line| !matches!(line, Line::Removed(_)))
            .count() as u32
    }

    /// The hunk as a patch of the file at `path` that `git apply` reads.
    pub(crate) fn patch(&self, path: &str) -> String {
        let mut patch = format!(
            "--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
            self.old_start,
            self.old_length(),
            self.new_start,
            self.new_length()
        );
        for line in self.lines.iter() {
            let (sign, text) = match line {
                Line::Same(text) => (' ', text),
                Line::Removed(text) => ('-', text),
                Line::Added(text) => ('+', text),
            };
            patch.push(sign);
            patch.push_str(text);
            patch.push('\n');
        }
        patch
    }
}

impl Diff {
    /// A new file, every line of `text` added.
    pub(crate) fn added_file(path: &str, text: &str) -> Self {
        let lines: Vec<Line> = text
            .lines()
            .map(|line| Line::Added(Cow::Owned(line.to_owned())))
            .collect();
        let hunks = if lines.is_empty() {
            Vec::new()
        } else {
            vec![Hunk {
                old_start: 0,
                new_start: 1,
                lines: Cow::Owned(lines),
            }]
        };
        Self {
            path: Cow::Owned(path.to_owned()),
            hunks: Cow::Owned(hunks),
        }
    }
}

/// The part of `old` that became a different part of `new`: what is left once the start and end they share are taken
/// off. Ranges are byte offsets on character boundaries.
fn changed(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let start: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let end: usize = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    (start..old.len() - end, start..new.len() - end)
}

/// For each line of a hunk, the part to pick out: a removed line followed by as many added ones is a change, and the
/// lines pair up in order.
fn emphasis(lines: &[Line]) -> Vec<Option<Range<usize>>> {
    let mut marks = vec![None; lines.len()];
    let mut index = 0;
    while index < lines.len() {
        let removed = run(&lines[index..], |line| matches!(line, Line::Removed(_)));
        let added = run(&lines[index + removed..], |line| {
            matches!(line, Line::Added(_))
        });
        for pair in 0..removed.min(added) {
            let (Line::Removed(old), Line::Added(new)) =
                (&lines[index + pair], &lines[index + removed + pair])
            else {
                unreachable!("the runs hold only removed and added lines");
            };
            let (old_part, new_part) = changed(old, new);
            marks[index + pair] = Some(old_part);
            marks[index + removed + pair] = Some(new_part);
        }
        index += (removed + added).max(1);
    }
    marks
}

/// How many lines at the start of `lines` match.
fn run(lines: &[Line], matches: impl Fn(&Line) -> bool) -> usize {
    lines.iter().take_while(|line| matches(line)).count()
}

/// How a changed line is drawn: its wash, its strong wash for the changed part, its edge bar and its sign.
struct Look {
    wash: Rgba,
    strong: Rgba,
    bar: Rgba,
    sign: &'static str,
}

fn look(line: &Line) -> Option<Look> {
    match line {
        Line::Same(_) => None,
        Line::Removed(_) => Some(Look {
            wash: rgba(0xE0705A1A),
            strong: rgba(0xE0705A47),
            bar: rgba(0xE0705ACC),
            sign: "−",
        }),
        Line::Added(_) => Some(Look {
            wash: rgba(0x7FC48A17),
            strong: rgba(0x7FC48A40),
            bar: rgba(0x7FC48ACC),
            sign: "+",
        }),
    }
}

/// Putting back the hunk at an index.
pub(crate) type UndoHunk = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// What a diff the user can act on does: a click on a new line's number picks it for the chat, and each hunk can be
/// undone when `undo` is given.
pub(crate) struct Hooks {
    pub(crate) picked: Option<(u32, u32)>,
    pub(crate) pick: PickLine,
    pub(crate) undo: Option<UndoHunk>,
}

/// Every hunk, with a note of how many lines are skipped between them. With `hooks` lines can be picked, and a band
/// over each hunk offers to undo it.
pub(crate) fn body(diff: &Diff, style: &CodeStyle, hooks: Option<&Hooks>) -> Columns {
    let mut columns = Columns::new(style);
    let mut next_old = None;
    let undo = hooks.and_then(|hooks| hooks.undo.as_ref());
    for (index, hunk) in diff.hunks.iter().enumerate() {
        let skipped = next_old
            .filter(|&next| hunk.old_start > next)
            .map(|next| hunk.old_start - next);
        columns = match (undo, skipped) {
            (Some(undo), _) => columns.row(undo_band(index, undo, style), note(skipped, style)),
            (None, Some(_)) => columns.row(
                band(style)
                    .w(px(GUTTER))
                    .justify_end()
                    .pr(px(SIGN_WIDTH / 2.))
                    .child("⋯"),
                note(skipped, style),
            ),
            (None, None) => columns,
        };
        columns = rows(columns, hunk, style, hooks);
        next_old = Some(hunk.old_start + hunk.old_length());
    }
    columns
}

/// The band between hunks, faint across the whole line.
fn band(style: &CodeStyle) -> Div {
    div()
        .h(px(30.))
        .my(px(6.))
        .flex()
        .items_center()
        .bg(theme::ink(0.02))
        .font_family(theme::UI_FONT)
        .text_size(px(11.5))
        .text_color(style.line_number)
}

/// How many unchanged lines lie before a hunk, if any.
fn note(skipped: Option<u32>, style: &CodeStyle) -> Div {
    band(style)
        .pl(px(4.))
        .pr(px(16.))
        .whitespace_nowrap()
        .children(skipped.map(|lines| format!("{lines} unchanged lines")))
}

/// The gutter's part of the band over hunk `index`, with the button that puts it back.
fn undo_band(index: usize, undo: &UndoHunk, style: &CodeStyle) -> Div {
    let undo = undo.clone();
    band(style).w(px(GUTTER)).pl(px(8.)).child(
        div()
            .id(("undo-hunk", index))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .bg(theme::on_glass())
            .text_color(theme::text_soft())
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
            .on_click(move |_, window, cx| undo(index, window, cx))
            .child("Undo"),
    )
}

fn rows(mut columns: Columns, hunk: &Hunk, style: &CodeStyle, hooks: Option<&Hooks>) -> Columns {
    let (mut old, mut new) = (hunk.old_start, hunk.new_start);
    for (line, mark) in hunk.lines.iter().zip(emphasis(&hunk.lines)) {
        let numbers = match line {
            Line::Same(_) => (Some(old), Some(new)),
            Line::Removed(_) => (Some(old), None),
            Line::Added(_) => (None, Some(new)),
        };
        old += u32::from(numbers.0.is_some());
        new += u32::from(numbers.1.is_some());
        let (gutter, code) = row(line, numbers, mark, style);
        let (gutter, code) = match (hooks, numbers.1) {
            (Some(hooks), Some(number)) => pickable(gutter, code, number, hooks),
            _ => (gutter, code),
        };
        columns = columns.row(gutter, code);
    }
    columns
}

/// A line of the new file the user can pick for the chat, washed while it is picked.
fn pickable(gutter: Div, code: Div, number: u32, hooks: &Hooks) -> (Div, Div) {
    let pick = hooks.pick.clone();
    let wash = hooks
        .picked
        .is_some_and(|(first, last)| (first..=last).contains(&number))
        .then(|| theme::with_alpha(theme::accent(), 0.16));
    (
        gutter
            .cursor_pointer()
            .when_some(wash, |gutter, wash| gutter.bg(wash))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                pick(number, event.modifiers.shift, window, cx);
            }),
        code.when_some(wash, |code, wash| code.bg(wash)),
    )
}

/// One line of the diff: its gutter part (edge bar, old and new numbers, sign) and its code part, both over the line's
/// wash.
fn row(
    line: &Line,
    numbers: (Option<u32>, Option<u32>),
    mark: Option<Range<usize>>,
    style: &CodeStyle,
) -> (Div, Div) {
    let (Line::Same(text) | Line::Removed(text) | Line::Added(text)) = line;
    let look = look(line);
    let mark = look
        .as_ref()
        .zip(mark)
        .map(|(look, range)| (range, Hsla::from(look.strong)));
    let part = || {
        div()
            .h(px(style.line_height()))
            .flex()
            .items_center()
            .when_some(look.as_ref(), |part, look| part.bg(look.wash))
    };
    let gutter = part()
        .w(px(GUTTER))
        .child(
            div()
                .w(px(2.))
                .h_full()
                .flex_none()
                .when_some(look.as_ref(), |bar, look| bar.bg(look.bar)),
        )
        .child(line_number(numbers.0, style))
        .child(line_number(numbers.1, style))
        .child(
            div()
                .w(px(SIGN_WIDTH))
                .flex_none()
                .flex()
                .justify_center()
                .when_some(look.as_ref(), |sign, look| {
                    sign.text_color(look.bar).child(look.sign)
                }),
        );
    let code = part()
        .pl(px(4.))
        .pr(px(16.))
        .text_color(style.plain)
        .whitespace_nowrap()
        .child(style.line(text, mark));
    (gutter, code)
}

pub(crate) fn line_number(number: Option<u32>, style: &CodeStyle) -> Div {
    div()
        .w(px(NUMBER_WIDTH))
        .flex_none()
        .flex()
        .justify_end()
        .pr(px(6.))
        .text_color(style.line_number)
        .children(number.map(|number| number.to_string()))
}

/// The counts as the panel and the edit's row show them: added in green, removed in red.
pub(crate) fn counts(diff: &Diff) -> Div {
    let (added, removed) = diff.counts();
    div()
        .flex()
        .gap(px(6.))
        .font_family(theme::MONO_FONT)
        .text_size(px(12.))
        .child(div().text_color(theme::green()).child(format!("+{added}")))
        .child(
            div()
                .text_color(theme::coral())
                .child(format!("−{removed}")),
        )
}

/// Reads a unified diff of any number of files, as `git diff` and `gh pr diff` write it. A file git calls binary has
/// no hunks.
pub(crate) fn parse(text: &str) -> Vec<Diff> {
    let mut reading = Reading::default();
    for line in text.lines() {
        if let Some(names) = line.strip_prefix("diff --git ") {
            reading.file(names);
        } else if line.starts_with("@@ ") {
            reading.hunk(line);
        } else {
            reading.line(line);
        }
    }
    reading.finish()
}

/// A diff part way through being read: the files done, and the file and hunk under way.
#[derive(Default)]
struct Reading {
    done: Vec<Diff>,
    path: Option<String>,
    hunks: Vec<Hunk>,
    hunk: Option<(u32, u32, Vec<Line>)>,
}

impl Reading {
    /// Starts the file a `diff --git a/old b/new` line names, under its new name.
    fn file(&mut self, names: &str) {
        self.end_file();
        self.path = names.rsplit_once(" b/").map(|(_, new)| new.to_owned());
    }

    fn hunk(&mut self, header: &str) {
        self.end_hunk();
        self.hunk = starts(header).map(|(old, new)| (old, new, Vec::new()));
    }

    /// A line of the hunk under way. Before the first hunk the lines are the file's header, and they are skipped.
    fn line(&mut self, line: &str) {
        let Some((_, _, lines)) = &mut self.hunk else {
            return;
        };
        let text = |rest: &str| Cow::Owned(rest.to_owned());
        match line.split_at_checked(1) {
            Some(("+", rest)) => lines.push(Line::Added(text(rest))),
            Some(("-", rest)) => lines.push(Line::Removed(text(rest))),
            Some((" ", rest)) => lines.push(Line::Same(text(rest))),
            Some(("\\", _)) => {}
            _ => lines.push(Line::Same(text(""))),
        }
    }

    fn end_hunk(&mut self) {
        if let Some((old_start, new_start, lines)) = self.hunk.take() {
            self.hunks.push(Hunk {
                old_start,
                new_start,
                lines: Cow::Owned(lines),
            });
        }
    }

    fn end_file(&mut self) {
        self.end_hunk();
        let hunks = std::mem::take(&mut self.hunks);
        if let Some(path) = self.path.take() {
            self.done.push(Diff {
                path: Cow::Owned(path),
                hunks: Cow::Owned(hunks),
            });
        }
    }

    fn finish(mut self) -> Vec<Diff> {
        self.end_file();
        self.done
    }
}

/// The first old and new line numbers of a hunk, from its `@@ -old[,count] +new[,count] @@` header.
fn starts(header: &str) -> Option<(u32, u32)> {
    let mut specs = header.split(' ').skip(1);
    let first = |spec: &str| spec.split(',').next()?.parse().ok();
    let old = first(specs.next()?.strip_prefix('-')?)?;
    let new = first(specs.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

const fn same(text: &'static str) -> Line {
    Line::Same(Cow::Borrowed(text))
}

const fn removed(text: &'static str) -> Line {
    Line::Removed(Cow::Borrowed(text))
}

const fn added(text: &'static str) -> Line {
    Line::Added(Cow::Borrowed(text))
}

/// The sample edit until the engine reports real ones.
pub(crate) const SAMPLE: Diff = Diff {
    path: Cow::Borrowed("crates/kratos-app/src/sidebar.rs"),
    hunks: Cow::Borrowed(&[
        Hunk {
            old_start: 41,
            new_start: 41,
            lines: Cow::Borrowed(&[
                same("fn card() -> Div {"),
                same("    div()"),
                removed("        .w(px(WIDTH))"),
                added("        .w(px(WIDTH)).min_w_0()"),
                same("        .flex()"),
                same("        .flex_col()"),
            ]),
        },
        Hunk {
            old_start: 88,
            new_start: 88,
            lines: Cow::Borrowed(&[
                same("fn thread_row(title: &'static str, age: &'static str) -> impl IntoElement {"),
                added(
                    "    // A long title ends in an ellipsis instead of pushing the age off the row.",
                ),
                same("    div()"),
                same("        .flex()"),
                removed("        .child(title)"),
                added("        .child(div().flex_1().min_w_0().truncate().child(title))"),
                same("        .child(age)"),
            ]),
        },
    ]),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_changed_part_is_what_the_lines_do_not_share() {
        let (old, new) = changed(".w(px(WIDTH))", ".w(px(WIDTH)).min_w_0()");
        assert_eq!(old, 13..13, "nothing was taken out");
        assert_eq!(&".w(px(WIDTH)).min_w_0()"[new], ".min_w_0()");
        let (old, new) = changed(".child(title)", ".child(div().child(title))");
        assert_eq!(&".child(title)"[old], "title");
        assert_eq!(&".child(div().child(title))"[new], "div().child(title)");
    }

    #[test]
    fn a_removed_line_followed_by_an_added_one_pairs_up() {
        let lines = [
            same("a"),
            removed("let x = 1;"),
            added("let x = 2;"),
            added("let y = 3;"),
        ];
        assert_eq!(
            emphasis(&lines),
            [None, Some(8..9), Some(8..9), None],
            "only the paired lines are picked out, and only where they differ"
        );
    }

    #[test]
    fn the_counts_add_up_and_the_first_change_is_found() {
        assert_eq!(SAMPLE.counts(), (3, 2));
        assert_eq!(SAMPLE.first_change(), 43);
    }

    #[test]
    fn a_diff_of_many_files_reads_into_one_diff_each() {
        let text = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -3,4 +3,4 @@ fn main() {
 keep
---old dashes
+++new pluses

\\ No newline at end of file
@@ -20 +20,2 @@
-x
+y
+z
diff --git a/old.rs b/new.rs
similarity index 90%
rename from old.rs
rename to new.rs
diff --git a/logo.png b/logo.png
Binary files a/logo.png and b/logo.png differ
";
        let diffs = parse(text);
        let paths: Vec<&str> = diffs.iter().map(|diff| diff.path.as_ref()).collect();
        assert_eq!(paths, ["src/a.rs", "new.rs", "logo.png"]);
        let first = &diffs[0];
        assert_eq!(first.hunks.len(), 2);
        assert_eq!((first.hunks[0].old_start, first.hunks[0].new_start), (3, 3));
        assert_eq!(
            first.hunks[0].lines.as_ref(),
            [
                same("keep"),
                removed("--old dashes"),
                added("++new pluses"),
                same(""),
            ],
            "a line inside a hunk is content even when it looks like a header"
        );
        assert_eq!(
            (first.hunks[1].old_start, first.hunks[1].new_start),
            (20, 20)
        );
        assert_eq!(first.counts(), (3, 2));
        assert!(diffs[1].hunks.is_empty() && diffs[2].hunks.is_empty());
    }
}
