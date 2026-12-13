use std::{rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnimationExt as _, AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, Transformation, Window, div, percentage, px,
};

use kratos_protocol::ApprovalDecision;

use crate::{
    assets::Icon,
    diff::{self, Diff},
    live::{End, Live, Part},
    markdown::{self, Scope},
    motion,
    orb::{Look, orb},
    theme,
    working::shimmer,
};

mod view;
pub(crate) use view::*;

pub(crate) const TICK: Duration = Duration::from_millis(40);
const CHARS_PER_TICK: usize = 4;
const OUTPUT_HEIGHT: f32 = 220.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Search,
    Read,
    Edit(&'static Diff),
    Changed,
    Run,
}

impl Tool {
    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            Self::Search => ("Searching", "Searched"),
            Self::Read => ("Reading", "Read"),
            Self::Edit(_) | Self::Changed => ("Editing", "Edited"),
            Self::Run => ("Running", "Ran"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Search => Icon::SEARCH,
            Self::Read => Icon::FILE,
            Self::Edit(_) | Self::Changed => Icon::PEN,
            Self::Run => Icon::TERMINAL,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Step {
    Think {
        ticks: u32,
    },
    Call {
        tool: Tool,
        target: &'static str,
        ticks: u32,
        output: &'static str,
    },
    Ask {
        command: &'static str,
        reason: &'static str,
    },
    Say(&'static str),
}

impl Step {
    fn ticks(&self) -> u32 {
        match self {
            Self::Think { ticks } | Self::Call { ticks, .. } => *ticks,
            Self::Ask { .. } => 0,
            Self::Say(text) => text.chars().count().div_ceil(CHARS_PER_TICK) as u32,
        }
    }

    fn shown(&self, index: usize, played: u32) -> Shown {
        let done = played == self.ticks();
        match *self {
            Self::Think { .. } => Shown::Thinking {
                seconds: seconds(played),
                done,
            },
            Self::Call {
                tool,
                target,
                output,
                ..
            } => Shown::Call {
                step: index,
                tool,
                target: target.into(),
                done,
                output: output.into(),
            },
            Self::Say(text) => Shown::Text(prefix(text, played as usize * CHARS_PER_TICK).into()),
            Self::Ask { command, reason } => Shown::Ask {
                command: command.into(),
                reason: reason.into(),
                answer: None,
            },
        }
    }
}

const TEST_OUTPUT: &str = "   Compiling kratos-app v0.1.0
    Finished `test` profile [unoptimized + debuginfo] target(s) in 6.42s
     Running unittests src/main.rs

running 12 tests
test thread::tests::a_short_first_line_is_the_title ... ok
test thread::tests::a_long_first_line_is_cut_at_a_word ... ok
test sidebar::tests::a_long_name_is_cut_short ... ok
test agent::tests::a_new_turn_is_thinking ... ok
test agent::tests::a_call_runs_once_thinking_is_done ... ok
test agent::tests::the_reply_arrives_a_few_characters_a_tick ... ok
test tree::tests::hidden_and_build_folders_are_skipped ... ok
test search::tests::a_match_is_found_without_regard_to_case ... ok
test zed::tests::colors_read_with_and_without_alpha ... ok
test diff::tests::counts_add_up ... ok
test main::tests::a_flag_gives_the_argument_after_it ... ok
test assets::tests::every_icon_loads_by_its_own_path ... ok

test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s";

pub(crate) const SAMPLE: &[Step] = &[
    Step::Think { ticks: 30 },
    Step::Call {
        tool: Tool::Search,
        target: "sidebar width",
        ticks: 14,
        output: "crates/kratos-app/src/sidebar.rs:12  pub(crate) const WIDTH: f32 = 248.;\n\
                 crates/kratos-app/src/shell.rs:786  sidebar::WIDTH",
    },
    Step::Call {
        tool: Tool::Read,
        target: "crates/kratos-app/src/sidebar.rs",
        ticks: 10,
        output: "",
    },
    Step::Call {
        tool: Tool::Read,
        target: "crates/kratos-app/src/shell.rs",
        ticks: 10,
        output: "",
    },
    Step::Say(
        "The sidebar's card has no minimum width, so on a narrow window its contents push past the column \
         instead of shrinking. I'll let the card shrink and cut long thread titles short.",
    ),
    Step::Call {
        tool: Tool::Edit(&diff::SAMPLE),
        target: "crates/kratos-app/src/sidebar.rs",
        ticks: 18,
        output: "",
    },
    Step::Ask {
        command: "cargo test -p kratos-app",
        reason: "Run the app's tests to check the change.",
    },
    Step::Call {
        tool: Tool::Run,
        target: "cargo test -p kratos-app",
        ticks: 60,
        output: TEST_OUTPUT,
    },
    Step::Say(
        "Done. The sidebar now shrinks with the window:\n\n\
         - The card gets `min_w_0()`, so its row can make it narrower than its contents.\n\
         - Long titles end in an ellipsis instead of running past the edge.\n\n\
         ```rust\ndiv()\n    .flex_1()\n    .min_w_0()\n    .truncate()\n    .child(thread.name)\n```\n\n\
         All **12 tests** pass.",
    ),
];

pub(crate) const SHORT: &[Step] = &[
    Step::Think { ticks: 20 },
    Step::Call {
        tool: Tool::Search,
        target: "acp session",
        ticks: 10,
        output: "crates/kratos-engine/src/providers/grok/acp.rs:41  session/new",
    },
    Step::Say(
        "I checked the ACP handshake. `grok agent stdio` answers `initialize` and opens a session.",
    ),
];

pub(crate) const ASKING: &[Step] = &[
    Step::Think { ticks: 20 },
    Step::Say("The branch is ready. I'd like to push it so CI runs on all three systems."),
    Step::Ask {
        command: "git push -u origin grok-acp-check",
        reason: "Push the branch so CI runs.",
    },
    Step::Say("Pushed. CI is running."),
];

pub(crate) const LONG: &[Step] = &[
    Step::Think { ticks: 40 },
    Step::Call {
        tool: Tool::Run,
        target: "cargo build --workspace",
        ticks: 3000,
        output: "",
    },
    Step::Say("The workspace builds."),
];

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
    Denied,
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
        Tool::Edit(_) | Tool::Changed => 2,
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

#[derive(Clone)]
pub(crate) enum Approval {
    Ask(Vec<SharedString>),
    AllowAll,
}

impl Approval {
    fn skips(&self, command: &str) -> bool {
        match self {
            Self::AllowAll => true,
            Self::Ask(allowed) => allowed.iter().any(|each| each == command),
        }
    }
}

enum Source {
    Sample {
        steps: &'static [Step],
        tick: u32,
        answers: Vec<Answer>,
        approval: Approval,
    },
    Live(Live),
}

pub(crate) struct Turn {
    source: Source,
    stopped: bool,
    open: Vec<usize>,
    folds: Vec<(usize, bool)>,
}

impl Turn {
    pub(crate) fn new(steps: &'static [Step]) -> Self {
        Self {
            source: Source::Sample {
                steps,
                tick: 0,
                answers: Vec::new(),
                approval: Approval::Ask(Vec::new()),
            },
            stopped: false,
            open: Vec::new(),
            folds: Vec::new(),
        }
    }

    pub(crate) fn live() -> Self {
        Self {
            source: Source::Live(Live::new()),
            stopped: false,
            open: Vec::new(),
            folds: Vec::new(),
        }
    }

    pub(crate) fn finished(steps: &'static [Step]) -> Self {
        let mut turn = Self::new(steps);
        turn.set_allow_all(true);
        while turn.advance() {}
        turn
    }

    pub(crate) fn live_state(&self) -> Option<&Live> {
        match &self.source {
            Source::Live(live) => Some(live),
            Source::Sample { .. } => None,
        }
    }

    pub(crate) fn live_state_mut(&mut self) -> Option<&mut Live> {
        match &mut self.source {
            Source::Live(live) => Some(live),
            Source::Sample { .. } => None,
        }
    }

    pub(crate) fn set_allow_all(&mut self, allow_all: bool) {
        if let Source::Sample { approval, .. } = &mut self.source {
            if allow_all {
                *approval = Approval::AllowAll;
            } else if matches!(approval, Approval::AllowAll) {
                *approval = Approval::Ask(Vec::new());
            }
        }
    }

    pub(crate) fn set_allowed(&mut self, allowed: Vec<SharedString>) {
        if let Source::Sample { approval, .. } = &mut self.source
            && !matches!(approval, Approval::AllowAll)
        {
            *approval = Approval::Ask(allowed);
        }
    }

    pub(crate) fn allowed(&self) -> Vec<SharedString> {
        match &self.source {
            Source::Sample {
                approval: Approval::Ask(allowed),
                ..
            } => allowed.clone(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn is_step_open(&self, step: usize) -> bool {
        self.open.contains(&step)
    }

    fn resting(&self, status: Status) -> Status {
        if self.stopped {
            Status::Stopped
        } else {
            status
        }
    }

    fn progress(&self) -> (Vec<Shown>, Status) {
        let Source::Sample {
            steps,
            tick,
            answers,
            approval,
        } = &self.source
        else {
            let live = self.live_state().expect("matched above");
            return live_progress(live, self.stopped);
        };
        let mut left = *tick;
        let mut asked = 0;
        let mut shown = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            if let Step::Ask { command, reason } = *step {
                let answer = answers.get(asked).copied();
                if answer.is_none() && approval.skips(command) {
                    continue;
                }
                asked += 1;
                shown.push(Shown::Ask {
                    command: command.into(),
                    reason: reason.into(),
                    answer,
                });
                match answer {
                    None => return (shown, self.resting(Status::Waiting)),
                    Some(Answer::Deny) => return (shown, Status::Denied),
                    Some(_) => continue,
                }
            }
            let length = step.ticks();
            let played = left.min(length);
            left -= played;
            shown.push(step.shown(index, played));
            if played < length {
                return (shown, self.resting(Status::Working));
            }
        }
        (shown, Status::Done)
    }

    pub(crate) fn status(&self) -> Status {
        self.progress().1
    }

    pub(crate) fn is_working(&self) -> bool {
        self.status() == Status::Working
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

    pub(crate) fn advance(&mut self) -> bool {
        let working = self.is_working();
        if let Source::Sample { tick, .. } = &mut self.source
            && working
        {
            *tick += 1;
        }
        self.is_working()
    }

    pub(crate) fn stop(&mut self) {
        if matches!(self.status(), Status::Working | Status::Waiting) {
            self.stopped = true;
        }
    }

    pub(crate) fn answer(&mut self, answer: Answer) {
        if self.status() != Status::Waiting {
            return;
        }
        let command = (answer == Answer::AlwaysAllow)
            .then(|| match self.progress().0.pop() {
                Some(Shown::Ask { command, .. }) => Some(command),
                _ => None,
            })
            .flatten();
        if let Source::Sample {
            answers, approval, ..
        } = &mut self.source
        {
            if let (Some(command), Approval::Ask(allowed)) = (command, approval) {
                allowed.push(command);
            }
            answers.push(answer);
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

    pub(crate) fn edits(&self) -> impl Iterator<Item = &'static Diff> {
        self.progress()
            .0
            .into_iter()
            .filter_map(|shown| match shown {
                Shown::Call {
                    tool: Tool::Edit(diff),
                    done: true,
                    ..
                } => Some(diff),
                _ => None,
            })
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
        self.live_state()?.parts.iter().find_map(|part| match part {
            Part::Ask {
                approval,
                decided: None,
                ..
            } => Some(approval.clone()),
            _ => None,
        })
    }
}

fn seconds(ticks: u32) -> u32 {
    ((ticks * TICK.as_millis() as u32) / 1000).max(1)
}

fn prefix(text: &'static str, chars: usize) -> &'static str {
    text.char_indices()
        .nth(chars)
        .map_or(text, |(end, _)| &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[Step] = &[
        Step::Think { ticks: 50 },
        Step::Call {
            tool: Tool::Run,
            target: "cargo test",
            ticks: 10,
            output: "ok",
        },
        Step::Say("Tests pass."),
    ];

    const ASKS: &[Step] = &[
        Step::Ask {
            command: "rm -rf target",
            reason: "Clear the build.",
        },
        Step::Say("Cleared."),
    ];

    fn at(tick: u32) -> Vec<Shown> {
        let mut turn = Turn::new(STEPS);
        for _ in 0..tick {
            turn.advance();
        }
        turn.progress().0
    }

    #[test]
    fn thinking_and_tool_calls_in_a_row_make_one_run() {
        let starts = |steps| -> Vec<(usize, usize)> {
            runs(Turn::finished(steps).progress().0)
                .iter()
                .map(|(start, run)| (*start, run.len()))
                .collect()
        };
        assert_eq!(
            starts(STEPS),
            [(0, 2), (2, 1)],
            "thinking, a call, then the reply"
        );
        assert_eq!(
            starts(SAMPLE),
            [(0, 4), (4, 1), (5, 2), (7, 1)],
            "the reply breaks the run, and the edit and test after it make a second run"
        );
    }

    #[test]
    fn a_finished_run_rests_folded_and_a_click_opens_it() {
        let mut turn = Turn::finished(STEPS);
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
        let (shown, _) = Turn::finished(STEPS).progress();
        let (_, run) = runs(shown).into_iter().next().expect("the turn has a run");
        let (title, detail) = run_summary(&run);
        assert_eq!(title, "Thought process");
        assert_eq!(detail, "ran 1 command");
    }

    #[test]
    fn a_run_heading_counts_each_file_once() {
        let read = |target: &'static str, step| Shown::Call {
            step,
            tool: Tool::Read,
            target: target.into(),
            done: true,
            output: SharedString::default(),
        };
        let run = [read("main.rs", 0), read("main.rs", 1), read("lib.rs", 2)];
        assert_eq!(run_summary(&run).1, "read 2 files");
    }

    #[test]
    fn a_new_turn_is_thinking() {
        assert_eq!(
            at(0),
            [Shown::Thinking {
                seconds: 1,
                done: false
            }]
        );
    }

    #[test]
    fn a_call_runs_once_thinking_is_done() {
        assert_eq!(
            at(55),
            [
                Shown::Thinking {
                    seconds: 2,
                    done: true
                },
                Shown::Call {
                    step: 1,
                    tool: Tool::Run,
                    target: "cargo test".into(),
                    done: false,
                    output: "ok".into(),
                },
            ]
        );
    }

    #[test]
    fn the_reply_arrives_a_few_characters_a_tick() {
        assert_eq!(at(62)[2], Shown::Text("Tests pa".into()));
    }

    #[test]
    fn a_finished_turn_shows_everything_and_stops() {
        let mut turn = Turn::new(STEPS);
        while turn.advance() {}
        assert_eq!(turn.status(), Status::Done);
        assert_eq!(turn.progress().0[2], Shown::Text("Tests pass.".into()));
        assert!(!turn.advance(), "a finished turn stays finished");
    }

    #[test]
    fn a_stopped_turn_goes_no_further() {
        let mut turn = Turn::new(STEPS);
        for _ in 0..10 {
            turn.advance();
        }
        turn.stop();
        assert_eq!(turn.status(), Status::Stopped);
        assert!(!turn.advance());
        assert_eq!(
            turn.progress().0.len(),
            1,
            "nothing after the thinking appears"
        );
    }

    #[test]
    fn a_turn_waits_for_an_answer_and_goes_on_once_allowed() {
        let mut turn = Turn::new(ASKS);
        assert_eq!(turn.status(), Status::Waiting);
        assert!(!turn.advance(), "waiting does not move the turn on");
        turn.answer(Answer::Allow);
        while turn.advance() {}
        assert_eq!(turn.status(), Status::Done);
        assert_eq!(turn.text(), "Cleared.");
    }

    #[test]
    fn a_waiting_turn_names_the_command_it_asks_about_until_answered() {
        let mut turn = Turn::new(ASKS);
        assert_eq!(turn.question().as_deref(), Some("rm -rf target"));
        turn.answer(Answer::Allow);
        assert_eq!(turn.question(), None, "an answered turn asks nothing");
    }

    #[test]
    fn denying_ends_the_turn_before_the_command() {
        let mut turn = Turn::new(ASKS);
        turn.answer(Answer::Deny);
        assert_eq!(turn.status(), Status::Denied);
        assert_eq!(turn.text(), "");
    }

    #[test]
    fn always_allowing_skips_the_card_for_that_command() {
        let mut turn = Turn::new(ASKS);
        turn.answer(Answer::AlwaysAllow);
        assert_eq!(turn.allowed(), ["rm -rf target"]);
        let mut next = Turn::new(ASKS);
        next.set_allowed(turn.allowed());
        assert_eq!(
            next.status(),
            Status::Working,
            "the same command does not ask again"
        );
    }

    #[test]
    fn full_access_runs_commands_without_asking() {
        let turn = Turn::finished(ASKS);
        assert_eq!(turn.status(), Status::Done);
        assert_eq!(turn.text(), "Cleared.");
    }

    #[test]
    fn an_always_allowed_command_keeps_the_answer_its_card_was_given() {
        let mut turn = Turn::new(ASKS);
        turn.answer(Answer::AlwaysAllow);
        assert_eq!(
            turn.progress().0[0],
            Shown::Ask {
                command: "rm -rf target".into(),
                reason: "Clear the build.".into(),
                answer: Some(Answer::AlwaysAllow),
            }
        );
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
