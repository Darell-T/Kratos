use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Div, FontWeight, InteractiveElement, ParentElement, Rgba, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use super::{DiffScope, Prompt, PullPage, Section, act::Send, since};
use crate::{
    assets::Icon,
    github,
    markdown::{self, InlineCode, Scope},
    pulls::{Commit, Details, PullRequest, SaidKind, State, Verdict},
    pulls_page::merged_color,
    theme,
};

const COMMITS_SHOWN: usize = 3;
const AVATAR: f32 = 24.;
const TEXT_SIZE: f32 = 13.;
const BUBBLE_RADIUS: f32 = 16.;
const TUCKED_RADIUS: f32 = 5.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MessageKind<'a> {
    Comment { delete_id: Option<&'a str> },
    Review(Verdict),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Message<'a> {
    author: &'a str,
    body: &'a str,
    when: &'a str,
    kind: MessageKind<'a>,
}

impl<'a> Message<'a> {
    fn verdict(self) -> Option<Verdict> {
        match self.kind {
            MessageKind::Review(verdict) => Some(verdict),
            MessageKind::Comment { .. } => None,
        }
    }

    fn delete_id(self) -> Option<&'a str> {
        match self.kind {
            MessageKind::Comment { delete_id } => delete_id,
            MessageKind::Review(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event<'a> {
    Pushed(usize, &'a Commit),
    Earlier(usize),
    Reviewed {
        author: &'a str,
        verdict: Verdict,
        when: &'a str,
    },
    Finished {
        merged: bool,
        when: &'a str,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Entry<'a> {
    Run(Vec<Message<'a>>),
    Notices(Vec<Event<'a>>),
}

fn timeline<'a>(
    pull: &'a PullRequest,
    details: &'a Details,
) -> Vec<(&'a str, Result<Message<'a>, Event<'a>>)> {
    let said = details.said.iter().map(|said| {
        let when = said.when.as_str();
        match &said.kind {
            SaidKind::Review(verdict)
                if *verdict != Verdict::Commented && said.body.trim().is_empty() =>
            {
                (
                    when,
                    Err(Event::Reviewed {
                        author: &said.author,
                        verdict: *verdict,
                        when,
                    }),
                )
            }
            kind => (
                when,
                Ok(Message {
                    author: &said.author,
                    body: &said.body,
                    when,
                    kind: match kind {
                        SaidKind::Comment { delete_id } => MessageKind::Comment {
                            delete_id: delete_id.as_deref(),
                        },
                        SaidKind::Review(verdict) => MessageKind::Review(*verdict),
                    },
                }),
            ),
        }
    });
    let pushed = details
        .commits
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.when.as_str(), Err(Event::Pushed(index, commit))));
    let finished = details.finished.as_deref().map(|when| {
        let merged = pull.state == State::Merged;
        (when, Err(Event::Finished { merged, when }))
    });
    let mut moments: Vec<(&str, Result<Message, Event>)> =
        said.chain(pushed).chain(finished).collect();
    moments.sort_by(|one, other| one.0.cmp(other.0));
    moments
}

fn entries<'a>(pull: &'a PullRequest, details: &'a Details) -> Vec<Entry<'a>> {
    let opening = Message {
        author: &pull.author,
        body: &details.description,
        when: &details.opened,
        kind: MessageKind::Comment { delete_id: None },
    };
    let mut entries = vec![Entry::Run(vec![opening])];
    for (_, moment) in timeline(pull, details) {
        match (moment, entries.last_mut()) {
            (Ok(message), Some(Entry::Run(run)))
                if matches!(message.kind, MessageKind::Comment { .. })
                    && run[0].author == message.author =>
            {
                run.push(message);
            }
            (Err(event), Some(Entry::Notices(events))) => events.push(event),
            (Ok(message), _) => entries.push(Entry::Run(vec![message])),
            (Err(event), _) => entries.push(Entry::Notices(vec![event])),
        }
    }
    entries.iter_mut().for_each(fold_commits);
    entries
}

fn fold_commits(entry: &mut Entry) {
    let Entry::Notices(events) = entry else {
        return;
    };
    let mut folded = Vec::with_capacity(events.len());
    for group in events.chunk_by(|one, other| {
        matches!(one, Event::Pushed(..)) && matches!(other, Event::Pushed(..))
    }) {
        if matches!(group[0], Event::Pushed(..)) && group.len() > COMMITS_SHOWN + 1 {
            let earlier = group.len() - COMMITS_SHOWN;
            folded.push(Event::Earlier(earlier));
            folded.extend_from_slice(&group[earlier..]);
        } else {
            folded.extend_from_slice(group);
        }
    }
    *events = folded;
}

impl PullPage {
    pub(super) fn conversation(
        &self,
        details: &Details,
        viewer: Option<&str>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> Div {
        let scope = Scope {
            style: &self.style,
            act: &self.copy,
            copied: None,
            agent_color: theme::text_muted(),
            code: InlineCode::Plain,
            text_size: TEXT_SIZE,
        };
        let mut written = 0;
        let mut groups = 0;
        let entries = entries(&self.pull, details)
            .into_iter()
            .map(|entry| match entry {
                Entry::Run(run) => {
                    let sender =
                        if viewer.is_some_and(|login| login.eq_ignore_ascii_case(run[0].author)) {
                            Sender::Mine
                        } else {
                            Sender::Theirs
                        };
                    let first = written;
                    written += run.len();
                    self.messages(&run, first, sender, now, &scope, cx)
                }
                Entry::Notices(events) => {
                    groups += 1;
                    notices(&events, groups, &self.pull.base, now, cx)
                }
            });
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .pb(px(16.))
            .children(entries)
    }
}

impl PullPage {
    fn messages(
        &self,
        run: &[Message],
        first: usize,
        sender: Sender,
        now: i64,
        scope: &Scope,
        cx: &mut Context<Self>,
    ) -> Div {
        let head = run[0];
        let verdict = head.verdict().map(verdict_words);
        let mine = sender == Sender::Mine;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.))
            .text_color(theme::text_muted())
            .child(github::avatar(head.author, AVATAR))
            .child(
                div()
                    .text_size(px(TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(head.author.to_owned()),
            )
            .when_some(verdict, |header, (icon, color, words)| {
                header.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .child(icon.render(13., color))
                        .child(words),
                )
            })
            .child(since(head.when, now));
        let len = run.len();
        let bubbles = run.iter().enumerate().map(|(index, message)| {
            let words = if message.body.trim().is_empty() {
                div()
                    .text_color(theme::text_faint())
                    .child("No description.")
            } else {
                markdown::render(message.body, (first + index, 0), scope)
            };
            let delete = message
                .delete_id()
                .map(|id| self.delete_control(id, first + index, cx));
            div()
                .group(SharedString::from(format!("message-{}", first + index)))
                .w_full()
                .flex()
                .items_end()
                .gap(px(8.))
                .when(mine, |row| row.justify_end())
                .children(delete)
                .child(bubble(words, sender, RunPlace::at(index, len)))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .when(mine, |run| run.items_end())
            .child(header.mb(px(6.)))
            .children(bubbles)
    }

    fn delete_control(&self, id: &str, number: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let armed = matches!(&self.prompt, Prompt::ConfirmDelete(armed) if armed == id);
        let id = id.to_owned();
        let control = div()
            .id(("delete-comment", number))
            .flex_none()
            .mb(px(6.))
            .px(px(6.))
            .h(px(22.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(12.))
            .on_click(cx.listener(move |page, _, window, cx| {
                if matches!(&page.prompt, Prompt::ConfirmDelete(armed) if armed == &id) {
                    page.send(Send::Delete(id.clone()), window, cx);
                } else {
                    page.prompt = Prompt::ConfirmDelete(id.clone());
                    cx.notify();
                }
            }));
        if armed {
            control
                .bg(Rgba {
                    a: 0.16,
                    ..theme::coral()
                })
                .text_color(theme::coral())
                .child(Icon::TRASH.render(13., theme::coral()))
                .child("Delete")
        } else {
            let group = SharedString::from(format!("message-{number}"));
            control
                .invisible()
                .group_hover(group, |style| style.visible())
                .hover(|style| style.bg(theme::on_glass()))
                .child(Icon::TRASH.render(13., theme::text_faint()))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sender {
    Mine,
    Theirs,
}

#[derive(Clone, Copy)]
enum RunPlace {
    Solo,
    First,
    Middle,
    Last,
}

impl RunPlace {
    fn at(index: usize, len: usize) -> Self {
        match (index > 0, index + 1 < len) {
            (false, false) => Self::Solo,
            (false, true) => Self::First,
            (true, true) => Self::Middle,
            (true, false) => Self::Last,
        }
    }

    fn top_radius(self) -> gpui::Pixels {
        px(match self {
            Self::Middle | Self::Last => TUCKED_RADIUS,
            Self::Solo | Self::First => BUBBLE_RADIUS,
        })
    }

    fn bottom_radius(self) -> gpui::Pixels {
        px(match self {
            Self::First | Self::Middle => TUCKED_RADIUS,
            Self::Solo | Self::Last => BUBBLE_RADIUS,
        })
    }
}

fn bubble(words: Div, sender: Sender, place: RunPlace) -> Div {
    let (top, bottom) = (place.top_radius(), place.bottom_radius());
    let bubble = div()
        .min_w_0()
        .max_w(relative(0.8))
        .px(px(16.))
        .py(px(10.))
        .rounded(px(BUBBLE_RADIUS))
        .text_color(theme::text());
    match sender {
        Sender::Mine => bubble
            .rounded_tr(top)
            .rounded_br(bottom)
            .bg(theme::ink(0.08))
            .child(words),
        Sender::Theirs => bubble
            .rounded_tl(top)
            .rounded_bl(bottom)
            .bg(theme::ink(0.035))
            .child(words),
    }
}

fn verdict_words(verdict: Verdict) -> (Icon, Rgba, &'static str) {
    match verdict {
        Verdict::Approved => (Icon::CHECK_PASSED, theme::green(), "approved"),
        Verdict::ChangesRequested => (Icon::CHECK_FAILED, theme::coral(), "requested changes"),
        Verdict::Commented => (Icon::USERS, theme::text_muted(), "reviewed"),
        Verdict::Dismissed => (Icon::USERS, theme::text_faint(), "had a review dismissed"),
    }
}

fn notices(
    events: &[Event],
    number: usize,
    base: &str,
    now: i64,
    cx: &mut Context<PullPage>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.))
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .children(events.iter().enumerate().map(|(index, event)| {
            let id = SharedString::from(format!("notice-{number}-{index}"));
            let line = div().flex().items_center().gap(px(5.));
            match *event {
                Event::Pushed(at, commit) => line
                    .children(
                        commit
                            .agents
                            .iter()
                            .map(|agent| agent.mark().render(12., agent.tint())),
                    )
                    .child(github::avatar(&commit.author, 16.))
                    .child(who(&commit.author))
                    .child("committed")
                    .child(link(id, commit.headline.clone()).on_click(
                        cx.listener(move |page, _, _, cx| page.inspect(DiffScope::Commit(at), cx)),
                    ))
                    .child(when(&commit.when, now)),
                Event::Earlier(count) => line.child(
                    link(id, format!("{count} earlier commits"))
                        .on_click(cx.listener(|page, _, _, cx| page.open(Section::Commits, cx))),
                ),
                Event::Reviewed {
                    author,
                    verdict,
                    when: at,
                } => {
                    let (icon, color, words) = verdict_words(verdict);
                    line.child(icon.render(13., color))
                        .child(github::avatar(author, 16.))
                        .child(who(author))
                        .child(words)
                        .child(when(at, now))
                }
                Event::Finished { merged, when: at } => {
                    let (icon, color, words) = if merged {
                        (
                            Icon::PR_MERGED,
                            merged_color(),
                            format!("Merged into {base}"),
                        )
                    } else {
                        (Icon::PR_CLOSED, theme::coral(), "Closed".to_owned())
                    };
                    line.child(icon.render(13., color))
                        .child(words)
                        .child(when(at, now))
                }
            }
        }))
}

fn who(login: &str) -> Div {
    div()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_soft())
        .child(login.to_owned())
}

fn when(stamp: &str, now: i64) -> Div {
    div()
        .text_color(theme::text_faint())
        .child(since(stamp, now))
}

fn link(id: SharedString, words: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .max_w(px(360.))
        .truncate()
        .cursor_pointer()
        .text_color(theme::text_soft())
        .hover(|style| style.text_color(theme::text()).underline())
        .child(words.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulls::{Conflicts, Review, Said};

    fn pull(state: State) -> PullRequest {
        PullRequest {
            number: 1,
            title: "Try it".into(),
            author: "darell".into(),
            branch: "try".into(),
            base: "main".into(),
            state,
            draft: false,
            review: Review::None,
            checks: Vec::new(),
            added: 0,
            removed: 0,
            updated: String::new(),
            url: String::new(),
            reviewers: Vec::new(),
        }
    }

    fn said(author: &str, body: &str, when: &str, verdict: Option<Verdict>) -> Said {
        Said {
            author: author.into(),
            body: body.into(),
            when: when.into(),
            kind: match verdict {
                Some(verdict) => SaidKind::Review(verdict),
                None => SaidKind::Comment { delete_id: None },
            },
        }
    }

    fn commit(headline: &str, when: &str) -> Commit {
        Commit {
            sha: headline.into(),
            headline: headline.into(),
            author: "darell".into(),
            agents: Vec::new(),
            when: when.into(),
        }
    }

    fn details(
        pull: &PullRequest,
        said: Vec<Said>,
        commits: Vec<Commit>,
        finished: Option<&str>,
    ) -> Details {
        Details {
            pull: pull.clone(),
            description: "Opens it.".into(),
            opened: "2026-12-01T10:00:00Z".into(),
            conflicts: Conflicts::None,
            commits,
            files: Vec::new(),
            said,
            finished: finished.map(str::to_owned),
        }
    }

    fn shape(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Run(run) => {
                    let bodies: Vec<&str> = run.iter().map(|message| message.body).collect();
                    format!("{}: {}", run[0].author, bodies.join(" / "))
                }
                Entry::Notices(events) => {
                    let events: Vec<String> = events
                        .iter()
                        .map(|event| match event {
                            Event::Pushed(_, commit) => commit.headline.clone(),
                            Event::Earlier(count) => format!("+{count}"),
                            Event::Reviewed { author, .. } => format!("{author} reviewed"),
                            Event::Finished { merged, .. } => {
                                if *merged { "merged" } else { "closed" }.to_owned()
                            }
                        })
                        .collect();
                    format!("notices: {}", events.join(", "))
                }
            })
            .collect()
    }

    #[test]
    fn messages_from_one_person_chain_and_events_between_them_group_as_notices() {
        let pull = pull(State::Merged);
        let details = details(
            &pull,
            vec![
                said(
                    "darell",
                    "And one more thing.",
                    "2026-12-01T10:05:00Z",
                    None,
                ),
                said("kim", "", "2026-12-01T11:00:00Z", Some(Verdict::Approved)),
                said("kim", "Nice.", "2026-12-01T11:01:00Z", None),
                said("kim", "Ship it.", "2026-12-01T11:02:00Z", None),
            ],
            vec![commit("Fix it", "2026-12-01T10:30:00Z")],
            Some("2026-12-01T12:00:00Z"),
        );
        assert_eq!(
            shape(&entries(&pull, &details)),
            [
                "darell: Opens it. / And one more thing.",
                "notices: Fix it, kim reviewed",
                "kim: Nice. / Ship it.",
                "notices: merged",
            ]
        );
    }

    #[test]
    fn a_review_with_words_heads_its_own_run_and_the_description_comes_first() {
        let pull = pull(State::Open);
        let details = details(
            &pull,
            vec![
                said("kim", "Why?", "2026-12-01T11:00:00Z", None),
                said(
                    "kim",
                    "Needs a test.",
                    "2026-12-01T11:01:00Z",
                    Some(Verdict::ChangesRequested),
                ),
            ],
            vec![commit("Started before opening", "2026-11-30T09:00:00Z")],
            None,
        );
        let entries = entries(&pull, &details);
        assert_eq!(
            shape(&entries),
            [
                "darell: Opens it.",
                "notices: Started before opening",
                "kim: Why?",
                "kim: Needs a test.",
            ]
        );
        let Entry::Run(review) = &entries[3] else {
            panic!("the review is a run of its own");
        };
        assert_eq!(review[0].verdict(), Some(Verdict::ChangesRequested));
    }

    #[test]
    fn a_long_row_of_commits_keeps_its_last_few_behind_a_count() {
        let pull = pull(State::Open);
        let commits = (0..6)
            .map(|index| commit(&format!("c{index}"), &format!("2026-12-01T10:1{index}:00Z")))
            .collect();
        let details = details(&pull, Vec::new(), commits, None);
        assert_eq!(
            shape(&entries(&pull, &details)),
            ["darell: Opens it.", "notices: +3, c3, c4, c5"]
        );
        let four = (0..4)
            .map(|index| commit(&format!("c{index}"), &format!("2026-12-01T10:1{index}:00Z")))
            .collect();
        let details = super::tests::details(&pull, Vec::new(), four, None);
        assert_eq!(
            shape(&entries(&pull, &details)),
            ["darell: Opens it.", "notices: c0, c1, c2, c3"],
            "folding one commit away would save no room"
        );
    }
}
