use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, Transformation, Window, div, percentage, px,
};

use kratos_protocol::ApprovalDecision;

use crate::{
    assets::Icon,
    live::{End, Live, Part},
    markdown::{self, Scope},
    motion,
    orb::{Look, orb},
    theme,
    working::shimmer,
};

mod view;
pub(crate) use view::*;

const OUTPUT_HEIGHT: f32 = 220.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Search,
    Read,
    Changed,
    Run,
}

impl Tool {
    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            Self::Search => ("Searching", "Searched"),
            Self::Read => ("Reading", "Read"),
            Self::Changed => ("Editing", "Edited"),
            Self::Run => ("Running", "Ran"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Search => Icon::SEARCH,
            Self::Read => Icon::FILE,
            Self::Changed => Icon::PEN,
            Self::Run => Icon::TERMINAL,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Allow,
    AlwaysAllow,
    Deny,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Working,
    Waiting,
    Done,
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Thinking {
        seconds: u32,
        done: bool,
    },
    Call {
        step: usize,
        tool: Tool,
        target: SharedString,
        done: bool,
        output: SharedString,
    },
    Ask {
        command: SharedString,
        reason: SharedString,
        answer: Option<Answer>,
    },
    Text(SharedString),
}

impl Shown {
    fn is_work(&self) -> bool {
        matches!(self, Self::Thinking { .. } | Self::Call { .. })
    }
}

const FILE_SLOTS: [usize; 2] = [1, 2];

fn tool_slot(tool: Tool) -> usize {
    match tool {
        Tool::Search => 0,
        Tool::Read => 1,
        Tool::Changed => 2,
        Tool::Run => 3,
    }
}

fn run_summary(run: &[Shown]) -> (&'static str, String) {
    let calls: Vec<(usize, &str)> = run
        .iter()
        .filter_map(|step| match step {
            Shown::Call { tool, target, .. } => Some((tool_slot(*tool), target.as_ref())),
            _ => None,
        })
        .collect();
    let counts: [usize; 4] = std::array::from_fn(|slot| {
        let mut targets: Vec<&str> = calls
            .iter()
            .filter(|&&(each, _)| each == slot)
            .map(|&(_, target)| target)
            .collect();
        if FILE_SLOTS.contains(&slot) {
            targets.sort_unstable();
            targets.dedup();
        }
        targets.len()
    });
    let phrase = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(one.to_owned()),
        _ => Some(many.replace('#', &count.to_string())),
    };
    let parts: Vec<String> = [
        phrase(counts[0], "searched once", "searched # times"),
        phrase(counts[1], "read 1 file", "read # files"),
        phrase(counts[2], "edited 1 file", "edited # files"),
        phrase(counts[3], "ran 1 command", "ran # commands"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let thought = run
        .iter()
        .any(|step| matches!(step, Shown::Thinking { .. }));
    let title = if thought { "Thought process" } else { "Worked" };
    (title, parts.join(", "))
}

fn runs(shown: Vec<Shown>) -> Vec<(usize, Vec<Shown>)> {
    let mut runs: Vec<(usize, Vec<Shown>)> = Vec::new();
    for (index, step) in shown.into_iter().enumerate() {
        match runs.last_mut() {
            Some((_, run)) if step.is_work() && run.last().is_some_and(Shown::is_work) => {
                run.push(step);
            }
            _ => runs.push((index, vec![step])),
        }
    }
    runs
}

pub(crate) struct Turn {
    pub(crate) live: Live,
    stopped: bool,
    open: Vec<usize>,
    folds: Vec<(usize, bool)>,
}

impl Turn {
    pub(crate) fn live() -> Self {
        Self {
            live: Live::new(),
            stopped: false,
            open: Vec::new(),
            folds: Vec::new(),
        }
    }

    pub(crate) fn is_step_open(&self, step: usize) -> bool {
        self.open.contains(&step)
    }

    fn progress(&self) -> (Vec<Shown>, Status) {
        live_progress(&self.live, self.stopped)
    }

    pub(crate) fn status(&self) -> Status {
        self.progress().1
    }

    pub(crate) fn question(&self) -> Option<SharedString> {
        let (shown, status) = self.progress();
        if status != Status::Waiting {
            return None;
        }
        shown.into_iter().rev().find_map(|shown| match shown {
            Shown::Ask {
                command,
                answer: None,
                ..
            } => Some(command),
            _ => None,
        })
    }

    pub(crate) fn stop(&mut self) {
        if matches!(self.status(), Status::Working | Status::Waiting) {
            self.stopped = true;
        }
    }

    pub(crate) fn toggle(&mut self, step: usize) {
        match self.open.iter().position(|&open| open == step) {
            Some(at) => {
                self.open.remove(at);
            }
            None => self.open.push(step),
        }
    }

    pub(crate) fn set_open(&mut self, run: usize, open: bool) {
        self.folds.retain(|&(each, _)| each != run);
        self.folds.push((run, open));
    }

    pub(crate) fn run_is_open(&self, run: usize, live: bool) -> bool {
        self.folds
            .iter()
            .find(|&&(each, _)| each == run)
            .map_or(live, |&(_, open)| open)
    }

    pub(crate) fn text(&self) -> String {
        let said: Vec<SharedString> = self
            .progress()
            .0
            .into_iter()
            .filter_map(|shown| match shown {
                Shown::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        said.join("\n\n")
    }
}

fn live_progress(live: &Live, stopped: bool) -> (Vec<Shown>, Status) {
    let mut shown: Vec<Shown> = live
        .parts
        .iter()
        .enumerate()
        .map(|(step, part)| part_row(step, part))
        .collect();
    let status = match &live.end {
        Some(End::Done | End::Failed) => Status::Done,
        Some(End::Stopped) => Status::Stopped,
        None if stopped => Status::Stopped,
        None if live.waiting() => Status::Waiting,
        None => Status::Working,
    };
    if shown.is_empty() && status == Status::Working {
        let seconds = live.started.elapsed().as_secs().max(1);
        shown.push(Shown::Thinking {
            seconds: u32::try_from(seconds).unwrap_or(u32::MAX),
            done: false,
        });
    }
    (shown, status)
}

fn part_row(step: usize, part: &Part) -> Shown {
    match part {
        Part::Reply { text, .. } => Shown::Text(text.clone().into()),
        Part::Command {
            command,
            output,
            done,
            ..
        } => Shown::Call {
            step,
            tool: Tool::Run,
            target: command.clone(),
            done: *done,
            output: output.clone(),
        },
        Part::Changes { files, done, .. } => Shown::Call {
            step,
            tool: Tool::Changed,
            target: files.clone(),
            done: *done,
            output: SharedString::default(),
        },
        Part::Ask {
            command,
            reason,
            decided,
            ..
        } => Shown::Ask {
            command: command.clone(),
            reason: reason.clone(),
            answer: decided.map(Answer::from),
        },
        Part::Used { tool, .. } => Shown::Call {
            step,
            tool: tool_named(tool),
            target: if tool_named(tool) == Tool::Run {
                tool.clone()
            } else {
                SharedString::default()
            },
            done: true,
            output: SharedString::default(),
        },
        Part::Trouble(said) => Shown::Text(format!("> {said}").into()),
    }
}

impl From<ApprovalDecision> for Answer {
    fn from(decision: ApprovalDecision) -> Self {
        match decision {
            ApprovalDecision::Accept => Self::Allow,
            ApprovalDecision::AcceptForSession => Self::AlwaysAllow,
            ApprovalDecision::Decline | ApprovalDecision::Cancel => Self::Deny,
        }
    }
}

fn tool_named(name: &str) -> Tool {
    match name {
        "Read" | "NotebookRead" => Tool::Read,
        "Grep" | "Glob" | "WebSearch" | "WebFetch" => Tool::Search,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Tool::Changed,
        _ => Tool::Run,
    }
}

impl Turn {
    pub(crate) fn live_request(&self) -> Option<kratos_protocol::ApprovalId> {
        self.live.parts.iter().find_map(|part| match part {
            Part::Ask {
                approval,
                decided: None,
                ..
            } => Some(approval.clone()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: Tool, target: &'static str, step: usize) -> Shown {
        Shown::Call {
            step,
            tool,
            target: target.into(),
            done: true,
            output: SharedString::default(),
        }
    }

    #[test]
    fn thinking_and_tool_calls_in_a_row_make_one_run() {
        let grouped = runs(vec![
            Shown::Thinking {
                seconds: 2,
                done: true,
            },
            call(Tool::Run, "cargo test", 1),
            Shown::Text("Tests pass.".into()),
            call(Tool::Changed, "sidebar.rs", 3),
        ]);
        let starts: Vec<_> = grouped
            .iter()
            .map(|(start, run)| (*start, run.len()))
            .collect();
        assert_eq!(starts, [(0, 2), (2, 1), (3, 1)]);
    }

    #[test]
    fn a_finished_run_rests_folded_and_a_click_opens_it() {
        let mut turn = Turn::live();
        turn.live.end = Some(End::Done);
        assert!(!turn.run_is_open(0, false));
        turn.set_open(0, true);
        assert!(turn.run_is_open(0, false));
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, false));
    }

    #[test]
    fn the_live_run_rests_open_and_a_click_folds_it() {
        let mut turn = Turn::live();
        assert!(turn.run_is_open(0, true));
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, true));
    }

    #[test]
    fn a_run_folded_while_live_stays_folded_once_it_finishes() {
        let mut turn = Turn::live();
        turn.set_open(0, false);
        assert!(!turn.run_is_open(0, false));
    }

    #[test]
    fn a_run_heading_counts_its_calls_in_words() {
        let run = [
            Shown::Thinking {
                seconds: 2,
                done: true,
            },
            call(Tool::Run, "cargo test", 1),
        ];
        let (title, detail) = run_summary(&run);
        assert_eq!(title, "Thought process");
        assert_eq!(detail, "ran 1 command");
    }

    #[test]
    fn a_run_heading_counts_each_file_once() {
        let run = [
            call(Tool::Read, "main.rs", 0),
            call(Tool::Read, "main.rs", 1),
            call(Tool::Read, "lib.rs", 2),
        ];
        assert_eq!(run_summary(&run).1, "read 2 files");
    }

    #[test]
    fn a_stopped_live_turn_becomes_stopped_and_asks_nothing() {
        let mut turn = Turn::live();
        turn.live.parts.push(Part::Ask {
            approval: kratos_protocol::ApprovalId::new("a1".into()),
            command: "rm -rf target".into(),
            reason: "Clear the build.".into(),
            decided: None,
        });
        assert_eq!(turn.status(), Status::Waiting);
        assert_eq!(turn.question().as_deref(), Some("rm -rf target"));
        turn.stop();
        assert_eq!(turn.status(), Status::Stopped);
        assert_eq!(turn.question(), None);
    }

    #[test]
    fn a_live_turn_with_nothing_reported_yet_is_thinking() {
        let (shown, status) = Turn::live().progress();
        assert_eq!(status, Status::Working);
        assert!(
            matches!(shown[..], [Shown::Thinking { done: false, .. }]),
            "{shown:?}"
        );
    }
}
