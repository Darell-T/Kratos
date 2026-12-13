use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px,
};

use super::{BAR, DiffScope, PullPage, Reading, since};
use crate::{
    assets::Icon,
    diff::{self, Diff},
    file_icon::FileIcon,
    pulls::{Commit, Details},
    pulls_page::{button, notice, now},
    theme,
};

const TREE_WIDTH: f32 = 300.;
const ROW: f32 = 26.;

#[derive(Debug, PartialEq, Eq)]
enum TreeRow<'a> {
    Folder(&'a str),
    File { index: usize, name: &'a str },
}

fn folder_and_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

pub(super) fn in_tree_order(diffs: &mut [Diff]) {
    diffs.sort_by(|one, other| folder_and_name(&one.path).cmp(&folder_and_name(&other.path)));
}

fn tree(diffs: &[Diff]) -> Vec<TreeRow<'_>> {
    let mut rows = Vec::new();
    let mut last = None;
    for (index, diff) in diffs.iter().enumerate() {
        let (folder, name) = folder_and_name(&diff.path);
        if last != Some(folder) && !folder.is_empty() {
            rows.push(TreeRow::Folder(folder));
        }
        last = Some(folder);
        rows.push(TreeRow::File { index, name });
    }
    rows
}

fn active_commit(scope: DiffScope, commits: &[Commit]) -> Option<(usize, &Commit)> {
    match scope {
        DiffScope::All => None,
        DiffScope::Commit(index) => commits.get(index).map(|commit| (index, commit)),
    }
}

fn steps(scope: DiffScope, commits: usize) -> (Option<DiffScope>, Option<DiffScope>) {
    match scope {
        DiffScope::Commit(0) if commits > 0 => (
            Some(DiffScope::All),
            (commits > 1).then_some(DiffScope::Commit(1)),
        ),
        DiffScope::Commit(index) if index < commits => (
            Some(DiffScope::Commit(index - 1)),
            (index + 1 < commits).then_some(DiffScope::Commit(index + 1)),
        ),
        DiffScope::All | DiffScope::Commit(_) => {
            (None, (commits > 0).then_some(DiffScope::Commit(0)))
        }
    }
}

impl PullPage {
    pub(super) fn files(&self, details: &Details, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.scope_bar(details, cx))
            .child(self.changes(cx))
            .into_any_element()
    }

    fn scope_bar(&self, details: &Details, cx: &mut Context<Self>) -> Div {
        let commits = details.commits.len();
        let (back, forward) = steps(self.scope, commits);
        let shown = active_commit(self.scope, &details.commits);
        div()
            .h(px(BAR))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(theme::ink(0.06))
            .child(step("previous-commit", Icon::CHEVRON_LEFT, back, cx))
            .child(step("next-commit", Icon::CHEVRON_RIGHT, forward, cx))
            .map(|bar| match shown {
                None => bar.child(div().child("All changes")).child(
                    div()
                        .text_color(theme::text_faint())
                        .child(format!("from {commits} commits")),
                ),
                Some((_, commit)) => bar
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(12.))
                            .text_color(theme::text_faint())
                            .child(commit.sha.chars().take(7).collect::<String>()),
                    )
                    .child(div().min_w_0().truncate().child(commit.headline.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme::text_faint())
                            .child(format!("{}, {}", commit.author, since(&commit.when, now()))),
                    ),
            })
            .child(div().flex_1())
            .when_some(shown, |bar, (index, _)| {
                bar.child(
                    div()
                        .flex_none()
                        .text_color(theme::text_faint())
                        .child(format!("Commit {} of {commits}", index + 1)),
                )
                .child(
                    button("all-changes", None, "Show all changes")
                        .on_click(cx.listener(|page, _, _, cx| page.inspect(DiffScope::All, cx))),
                )
            })
    }

    fn changes(&self, cx: &mut Context<Self>) -> AnyElement {
        let shown = match self.diffs.get(&self.shown_sha()) {
            None | Some(Reading::Loading) => notice("Reading the diff…"),
            Some(Reading::Failed(why)) => notice(why.clone()).child(
                button("retry-diff", Some(Icon::RETRY), "Try again").on_click(cx.listener(
                    |page, _, _, cx| {
                        let sha = page.shown_sha();
                        page.load_diff(sha, cx);
                    },
                )),
            ),
            Some(Reading::Read(diffs)) if diffs.is_empty() => notice("No files changed."),
            Some(Reading::Read(diffs)) => {
                let picked = self.picked.min(diffs.len() - 1);
                return div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(file_tree(diffs, picked, cx))
                    .child(self.diff(&diffs[picked]))
                    .into_any_element();
            }
        };
        shown.p(px(20.)).into_any_element()
    }

    fn diff(&self, diff: &Diff) -> Div {
        let (folder, name) = folder_and_name(&diff.path);
        let body = if diff.hunks.is_empty() {
            notice("No lines to show, such as for a renamed or binary file.")
                .p(px(20.))
                .into_any_element()
        } else {
            self.diff_scroll
                .over(diff::body(diff, &self.style, None).scrolling(&self.diff_scroll.handle))
                .into_any_element()
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .when_some(self.style.surface, |column, surface| column.bg(surface))
            .child(
                div()
                    .h(px(BAR))
                    .flex_none()
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::ink(0.06))
                    .text_size(px(12.5))
                    .child(FileIcon::file(name).render(15.))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .when(!folder.is_empty(), |path| {
                                path.child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_color(theme::text_muted())
                                        .child(format!("{folder}/")),
                                )
                            })
                            .child(div().flex_none().child(name.to_owned())),
                    )
                    .child(diff::counts(diff))
                    .child(div().flex_1()),
            )
            .child(body)
    }
}

fn step(
    id: &'static str,
    icon: Icon,
    to: Option<DiffScope>,
    cx: &mut Context<PullPage>,
) -> Stateful<Div> {
    let button = div()
        .id(id)
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.));
    match to {
        Some(scope) => button
            .cursor_pointer()
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |page, _, _, cx| page.inspect(scope, cx)))
            .child(icon.render(14., theme::text_muted())),
        None => button.child(icon.render(14., theme::ink(0.2))),
    }
}

fn file_tree(diffs: &[Diff], picked: usize, cx: &mut Context<PullPage>) -> Stateful<Div> {
    let rows = tree(diffs).into_iter().map(|row| match row {
        TreeRow::Folder(folder) => {
            let last = folder.rsplit('/').next().unwrap_or(folder);
            line(theme::text_muted())
                .px(px(8.))
                .child(FileIcon::folder(last, true).render(15.))
                .child(name(folder))
                .into_any_element()
        }
        TreeRow::File { index, name: file } => {
            let chosen = index == picked;
            let indent = if folder_and_name(&diffs[index].path).0.is_empty() {
                8.
            } else {
                24.
            };
            line(if chosen {
                theme::text()
            } else {
                theme::text_soft()
            })
            .id(("changed-file", index))
            .pl(px(indent))
            .pr(px(8.))
            .cursor_pointer()
            .when(chosen, |row| row.bg(theme::hover()))
            .hover(|style| style.bg(theme::hover()))
            .on_click(cx.listener(move |page, _, _, cx| page.pick(index, cx)))
            .child(FileIcon::file(file).render(15.))
            .child(name(file))
            .child(diff::counts(&diffs[index]).text_size(px(11.)))
            .into_any_element()
        }
    });
    div()
        .id("changed-files")
        .w(px(TREE_WIDTH))
        .flex_none()
        .p(px(6.))
        .flex()
        .flex_col()
        .border_r_1()
        .border_color(theme::ink(0.06))
        .overflow_y_scroll()
        .children(rows)
}

fn line(color: gpui::Rgba) -> Div {
    div()
        .h(px(ROW))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(6.))
        .text_size(px(12.5))
        .text_color(color)
}

fn name(text: &str) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(SharedString::from(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(paths: &[&'static str]) -> Vec<Diff> {
        diff::parse(
            &paths
                .iter()
                .map(|path| format!("diff --git a/{path} b/{path}\n"))
                .collect::<String>(),
        )
    }

    #[test]
    fn the_tree_lists_files_outside_folders_first_then_each_folder_once() {
        let mut diffs = named(&["src/b.rs", "README.md", "docs/plan.md", "src/a.rs"]);
        in_tree_order(&mut diffs);
        assert_eq!(
            tree(&diffs),
            [
                TreeRow::File {
                    index: 0,
                    name: "README.md"
                },
                TreeRow::Folder("docs"),
                TreeRow::File {
                    index: 1,
                    name: "plan.md"
                },
                TreeRow::Folder("src"),
                TreeRow::File {
                    index: 2,
                    name: "a.rs"
                },
                TreeRow::File {
                    index: 3,
                    name: "b.rs"
                },
            ]
        );
    }

    #[test]
    fn stepping_runs_from_every_change_through_each_commit_and_stops_at_the_last() {
        assert_eq!(steps(DiffScope::All, 3), (None, Some(DiffScope::Commit(0))));
        assert_eq!(
            steps(DiffScope::Commit(0), 3),
            (Some(DiffScope::All), Some(DiffScope::Commit(1)))
        );
        assert_eq!(
            steps(DiffScope::Commit(2), 3),
            (Some(DiffScope::Commit(1)), None)
        );
        assert_eq!(
            steps(DiffScope::All, 0),
            (None, None),
            "no commits, nowhere to go"
        );
    }

    #[test]
    fn out_of_range_commit_index_falls_back_to_all_changes() {
        let commit = |sha: &str| Commit {
            sha: sha.into(),
            headline: sha.into(),
            author: "darell".into(),
            agents: Vec::new(),
            when: String::new(),
        };
        let commits = vec![commit("a1"), commit("b2")];
        assert_eq!(active_commit(DiffScope::Commit(3), &commits), None);
        assert_eq!(
            active_commit(DiffScope::Commit(1), &commits).map(|(index, _)| index),
            Some(1)
        );
        assert_eq!(
            steps(DiffScope::Commit(3), 2),
            (None, Some(DiffScope::Commit(0)))
        );
        assert_eq!(steps(DiffScope::Commit(0), 0), (None, None));
    }
}
