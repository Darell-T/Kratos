//! The column beside a pull request's conversation, commits and checks, as GitHub has: who reviewed it, how its checks
//! stand, how big it is, who made its commits, its branches, and when it was opened and last changed.

use gpui::prelude::FluentBuilder as _;
use gpui::{Div, FontWeight, ParentElement, Rgba, SharedString, Styled, div, px, relative};

use crate::{
    assets::Icon,
    github,
    pull_page::since,
    pulls::{Details, Outcome, PullRequest, Verdict},
    pulls_page::running_color,
    theme,
};

pub(crate) const WIDTH: f32 = 260.;

/// Where a reviewer stands: their latest verdict, or none yet when they were only asked.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reviewer {
    name: String,
    verdict: Option<Verdict>,
}

pub(crate) fn column(pull: &PullRequest, details: &Details, now: i64) -> Div {
    div()
        .w(px(WIDTH))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(18.))
        .child(part("Reviewers", reviewers_part(&reviewers(pull, details))))
        .child(part("Checks", checks_part(pull)))
        .child(part("Changes", changes_part(pull, details.files.len())))
        .child(part("Commits", commits_part(details)))
        .child(part("Branches", branches_part(pull)))
        .child(part(
            "Activity",
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(line("Opened", since(&details.opened, now)))
                .child(line("Updated", since(&pull.updated, now))),
        ))
}

fn part(title: &'static str, content: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .pb(px(14.))
        .border_b_1()
        .border_color(theme::divider())
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(title),
        )
        .child(content)
}

fn line(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap(px(8.))
        .child(
            div()
                .w(px(64.))
                .text_color(theme::text_faint())
                .child(label),
        )
        .child(div().flex_1().min_w_0().truncate().child(value.into()))
}

fn faint(text: &'static str) -> Div {
    div().text_color(theme::text_faint()).child(text)
}

/// Everyone who reviewed, with their latest verdict, then everyone asked who has not yet.
fn reviewers(pull: &PullRequest, details: &Details) -> Vec<Reviewer> {
    let mut reviewers: Vec<Reviewer> = Vec::new();
    for said in &details.said {
        let Some(verdict) = said.verdict else {
            continue;
        };
        match reviewers.iter_mut().find(|each| each.name == said.author) {
            Some(each) => each.verdict = Some(verdict),
            None => reviewers.push(Reviewer {
                name: said.author.clone(),
                verdict: Some(verdict),
            }),
        }
    }
    for asked in &pull.reviewers {
        if !reviewers.iter().any(|each| &each.name == asked) {
            reviewers.push(Reviewer {
                name: asked.clone(),
                verdict: None,
            });
        }
    }
    reviewers
}

fn reviewers_part(reviewers: &[Reviewer]) -> Div {
    if reviewers.is_empty() {
        return faint("No reviews");
    }
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(reviewers.iter().map(|reviewer| {
            let (icon, color, word) = match reviewer.verdict {
                Some(Verdict::Approved) => (Icon::CHECK_PASSED, theme::green(), "Approved"),
                Some(Verdict::ChangesRequested) => (Icon::CHECK_FAILED, theme::coral(), "Changes"),
                Some(Verdict::Commented) => (Icon::USERS, theme::text_muted(), "Commented"),
                Some(Verdict::Dismissed) => (Icon::USERS, theme::text_faint(), "Dismissed"),
                None => (Icon::CHECK_RUNNING, running_color(), "Waiting"),
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon.render(14., color))
                .child(github::avatar(&reviewer.name, 20.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(reviewer.name.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::text_faint())
                        .child(word),
                )
        }))
}

fn checks_part(pull: &PullRequest) -> Div {
    if pull.checks.is_empty() {
        return faint("No checks");
    }
    let count = |outcome: Outcome, icon: Icon, color: Rgba, word: &'static str| {
        let count = pull.count(outcome);
        (count > 0).then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon.render(14., color))
                .child(format!("{count} {word}"))
        })
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(count(
            Outcome::Failed,
            Icon::CHECK_FAILED,
            theme::coral(),
            "failed",
        ))
        .children(count(
            Outcome::Running,
            Icon::CHECK_RUNNING,
            running_color(),
            "running",
        ))
        .children(count(
            Outcome::Passed,
            Icon::CHECK_PASSED,
            theme::green(),
            "passed",
        ))
}

/// The size in lines and files, over a bar split between what was added and what was removed.
fn changes_part(pull: &PullRequest, files: usize) -> Div {
    let total = pull.added + pull.removed;
    let added = if total == 0 {
        0.
    } else {
        pull.added as f32 / total as f32
    };
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .text_color(theme::green())
                        .child(format!("+{}", pull.added)),
                )
                .child(
                    div()
                        .text_color(theme::coral())
                        .child(format!("−{}", pull.removed)),
                )
                .child(div().flex_1())
                .child(div().text_color(theme::text_muted()).child(if files == 1 {
                    "1 file".to_owned()
                } else {
                    format!("{files} files")
                })),
        )
        .child(
            div()
                .h(px(6.))
                .flex()
                .rounded(px(3.))
                .overflow_hidden()
                .bg(theme::on_glass())
                .when(total > 0, |bar| {
                    bar.child(div().h_full().w(relative(added)).bg(theme::green()))
                        .child(div().h_full().flex_1().bg(theme::coral()))
                }),
        )
}

/// Who made the commits, in the order they first committed, with how many each made.
fn commits_part(details: &Details) -> Div {
    let mut authors: Vec<(&str, usize)> = Vec::new();
    for commit in &details.commits {
        match authors.iter_mut().find(|(name, _)| *name == commit.author) {
            Some((_, count)) => *count += 1,
            None => authors.push((&commit.author, 1)),
        }
    }
    if authors.is_empty() {
        return faint("No commits");
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .children(authors.into_iter().map(|(name, count)| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(github::avatar(name, 20.))
                .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                .child(
                    div()
                        .text_color(theme::text_faint())
                        .child(count.to_string()),
                )
        }))
}

fn branches_part(pull: &PullRequest) -> Div {
    let name = |name: &str| {
        div()
            .min_w_0()
            .truncate()
            .font_family(theme::MONO_FONT)
            .text_size(px(12.))
            .child(name.to_owned())
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(name(&pull.branch))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(theme::text_faint())
                .child("into")
                .child(name(&pull.base).text_color(theme::text())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::{Conflicts, Review, Said, State};

    fn said(author: &str, verdict: Option<Verdict>) -> Said {
        Said {
            author: author.into(),
            body: String::new(),
            when: String::new(),
            verdict,
            delete_id: None,
        }
    }

    #[test]
    fn each_reviewer_shows_their_latest_verdict_then_the_ones_still_asked() {
        let pull = PullRequest {
            number: 1,
            title: String::new(),
            author: "darell".into(),
            branch: String::new(),
            base: String::new(),
            state: State::Open,
            draft: false,
            review: Review::Required,
            checks: Vec::new(),
            added: 0,
            removed: 0,
            updated: String::new(),
            url: String::new(),
            reviewers: vec!["kim".into(), "sam".into()],
        };
        let details = Details {
            pull: pull.clone(),
            description: String::new(),
            opened: String::new(),
            conflicts: Conflicts::None,
            commits: Vec::new(),
            files: Vec::new(),
            said: vec![
                said("kim", Some(Verdict::ChangesRequested)),
                said("lee", None),
                said("kim", Some(Verdict::Approved)),
            ],
            finished: None,
        };
        let found = reviewers(&pull, &details);
        let found: Vec<(&str, Option<Verdict>)> = found
            .iter()
            .map(|each| (each.name.as_str(), each.verdict))
            .collect();
        assert_eq!(
            found,
            [("kim", Some(Verdict::Approved)), ("sam", None)],
            "a plain comment is no review"
        );
    }
}
