//! An edit's diff: each changed stretch of the file with a few lines around it, the old and new line numbers, removed
//! lines over a red wash and added ones over a green wash, and, where a line was changed rather than replaced, the
//! changed part picked out more strongly.

use std::ops::Range;

use gpui::prelude::FluentBuilder as _;
use gpui::{Div, Hsla, ParentElement, Rgba, Styled, div, px, rgba};

use crate::{
    code::{CodeStyle, Columns},
    theme,
};

const NUMBER_WIDTH: f32 = 38.;
const SIGN_WIDTH: f32 = 18.;
/// The gutter: the edge bar, two columns of numbers and the sign.
const GUTTER: f32 = 2. + NUMBER_WIDTH * 2. + SIGN_WIDTH;

/// The edit to one file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Diff {
    pub(crate) path: &'static str,
    pub(crate) hunks: &'static [Hunk],
}

/// One changed stretch of the file, starting at these line numbers in the old file and the new one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Hunk {
    pub(crate) old_start: u32,
    pub(crate) new_start: u32,
    pub(crate) lines: &'static [Line],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Line {
    Same(&'static str),
    Removed(&'static str),
    Added(&'static str),
}

impl Diff {
    /// Lines added and lines removed.
    pub(crate) fn counts(&self) -> (usize, usize) {
        let lines = || self.hunks.iter().flat_map(|hunk| hunk.lines);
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
                (lines[index + pair], lines[index + removed + pair])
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

fn look(line: Line) -> Option<Look> {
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

/// Every hunk, with a note of how many lines are skipped between them.
pub(crate) fn body(diff: &'static Diff, style: &CodeStyle) -> Columns {
    let mut columns = Columns::new(style);
    let mut next_old = None;
    for hunk in diff.hunks {
        if let Some(next) = next_old.filter(|&next| hunk.old_start > next) {
            columns = skipped(columns, hunk.old_start - next, style);
        }
        columns = rows(columns, hunk, style);
        next_old = Some(hunk.old_start + hunk.old_length());
    }
    columns
}

/// The note between hunks: how many unchanged lines lie between them.
fn skipped(columns: Columns, lines: u32, style: &CodeStyle) -> Columns {
    let band = || {
        div()
            .h(px(30.))
            .my(px(6.))
            .flex()
            .items_center()
            .bg(theme::ink(0.02))
            .font_family(theme::UI_FONT)
            .text_size(px(11.5))
            .text_color(style.line_number)
    };
    columns.row(
        band()
            .w(px(GUTTER))
            .justify_end()
            .pr(px(SIGN_WIDTH / 2.))
            .child("⋯"),
        band()
            .pl(px(4.))
            .pr(px(16.))
            .whitespace_nowrap()
            .child(format!("{lines} unchanged lines")),
    )
}

fn rows(mut columns: Columns, hunk: &'static Hunk, style: &CodeStyle) -> Columns {
    let (mut old, mut new) = (hunk.old_start, hunk.new_start);
    for (&line, mark) in hunk.lines.iter().zip(emphasis(hunk.lines)) {
        let numbers = match line {
            Line::Same(_) => (Some(old), Some(new)),
            Line::Removed(_) => (Some(old), None),
            Line::Added(_) => (None, Some(new)),
        };
        old += u32::from(numbers.0.is_some());
        new += u32::from(numbers.1.is_some());
        let (gutter, code) = row(line, numbers, mark, style);
        columns = columns.row(gutter, code);
    }
    columns
}

/// One line of the diff: its gutter part (edge bar, old and new numbers, sign) and its code part, both over the line's
/// wash.
fn row(
    line: Line,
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

/// The sample edit until the engine reports real ones.
pub(crate) const SAMPLE: Diff = Diff {
    path: "crates/kratos-app/src/sidebar.rs",
    hunks: &[
        Hunk {
            old_start: 41,
            new_start: 41,
            lines: &[
                Line::Same("fn card() -> Div {"),
                Line::Same("    div()"),
                Line::Removed("        .w(px(WIDTH))"),
                Line::Added("        .w(px(WIDTH)).min_w_0()"),
                Line::Same("        .flex()"),
                Line::Same("        .flex_col()"),
            ],
        },
        Hunk {
            old_start: 88,
            new_start: 88,
            lines: &[
                Line::Same(
                    "fn thread_row(title: &'static str, age: &'static str) -> impl IntoElement {",
                ),
                Line::Added(
                    "    // A long title ends in an ellipsis instead of pushing the age off the row.",
                ),
                Line::Same("    div()"),
                Line::Same("        .flex()"),
                Line::Removed("        .child(title)"),
                Line::Added("        .child(div().flex_1().min_w_0().truncate().child(title))"),
                Line::Same("        .child(age)"),
            ],
        },
    ],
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
            Line::Same("a"),
            Line::Removed("let x = 1;"),
            Line::Added("let x = 2;"),
            Line::Added("let y = 3;"),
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
}
