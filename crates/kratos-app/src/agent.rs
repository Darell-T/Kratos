//! An agent's turn in a thread: its thinking, its tool calls, the commands it asks to run, and its reply, shown as
//! they arrive. Until the engine streams real turns, a sample turn plays back on a timer, one tick at a time.

use std::{rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Div, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use kratos_protocol::ApprovalDecision;

use crate::{
    assets::Icon,
    diff::{self, Diff},
    live::{End, Live, Part},
    markdown::{self, Scope},
    theme,
    working::{Mark, shimmer, working},
};

mod view;
pub(crate) use view::*;

/// How often a playing turn moves on.
pub(crate) const TICK: Duration = Duration::from_millis(40);
/// How many characters of a reply arrive each tick.
const CHARS_PER_TICK: usize = 4;
/// The tallest a tool's output shows before it scrolls.
const OUTPUT_HEIGHT: f32 = 220.;

/// A tool an agent calls, with what it reports once done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Search,
    Read,
    Edit(&'static Diff),
    /// Files a live turn changed, with no diff kept here.
    Changed,
    Run,
}

impl Tool {
    /// What the call row says while the tool runs, and once it is done.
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

/// One step of a turn, in the order it happens.
#[derive(Debug)]
pub(crate) enum Step {
    Think {
        ticks: u32,
    },
    Call {
        tool: Tool,
        target: &'static str,
        ticks: u32,
        /// What the tool gave back, shown when its row is opened.
        output: &'static str,
    },
    /// The agent asks to run a command and waits for the answer.
    Ask {
        command: &'static str,
        reason: &'static str,
    },
    Say(&'static str),
}

impl Step {
    /// How many ticks the step takes to play. Asking takes none: it waits for an answer instead.
    fn ticks(&self) -> u32 {
        match self {
            Self::Think { ticks } | Self::Call { ticks, .. } => *ticks,
            Self::Ask { .. } => 0,
            Self::Say(text) => text.chars().count().div_ceil(CHARS_PER_TICK) as u32,
        }
    }

    /// The step as it shows once it has played `played` ticks. Step `index` of its turn names a call's output.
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

/// A sample turn until the engine streams real ones.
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

/// A short finished exchange, for the sample threads in the sidebar.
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

/// A sample turn that waits on you: it asks before pushing.
pub(crate) const ASKING: &[Step] = &[
    Step::Think { ticks: 20 },
    Step::Say("The branch is ready. I'd like to push it so CI runs on all three systems."),
    Step::Ask {
        command: "git push -u origin grok-acp-check",
        reason: "Push the branch so CI runs.",
    },
    Step::Say("Pushed. CI is running."),
];

/// A long sample turn that keeps a thread working for a while.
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

/// How a request to run a command was answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Allow,
    /// Allow, and don't ask again for this command in this thread.
    AlwaysAllow,
    Deny,
}

/// Where a turn stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Working,
    /// Waiting for an answer to a command it asked to run.
    Waiting,
    Done,
    /// You stopped it.
    Stopped,
    /// You denied a command, which ended it.
    Denied,
}

/// A step as it shows at one moment of the turn.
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
    /// Whether the step is part of the agent's work on the way to its reply: thinking or a tool call.
    fn is_work(&self) -> bool {
        matches!(self, Self::Thinking { .. } | Self::Call { .. })
    }
}

/// The shown steps in runs, each with the place of its first step: thinking and tool calls in a row make one run,
/// and every other step is a run of its own.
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

/// An agent's turn: its steps, how far it has played, and what you did to it.
pub(crate) struct Turn {
    steps: &'static [Step],
    tick: u32,
    stopped: bool,
    /// The answers to the commands it asked to run, in order.
    answers: Vec<Answer>,
    /// Commands the thread runs without asking: all of them under Full access, or the ones always allowed.
    pub(crate) allow_all: bool,
    pub(crate) allowed: Vec<SharedString>,
    /// The tool calls whose output is open.
    open: Vec<usize>,
    /// The runs of steps folded to their summary, by the place of their first step.
    folded: Vec<usize>,
    /// What the engine reported, for a turn it runs. Such a turn has no steps of its own.
    pub(crate) live: Option<Live>,
}

impl Turn {
    pub(crate) fn new(steps: &'static [Step]) -> Self {
        Self {
            steps,
            tick: 0,
            stopped: false,
            answers: Vec::new(),
            allow_all: false,
            allowed: Vec::new(),
            open: Vec::new(),
            folded: Vec::new(),
            live: None,
        }
    }

    /// A turn the engine runs, filled in as it reports.
    pub(crate) fn live() -> Self {
        let mut turn = Self::new(&[]);
        turn.live = Some(Live::new());
        turn
    }

    /// A turn that has played to its end, with every command it asks to run allowed.
    pub(crate) fn finished(steps: &'static [Step]) -> Self {
        let mut turn = Self::new(steps);
        turn.allow_all = true;
        while turn.advance() {}
        turn
    }

    /// Whether a command runs without a card.
    fn skips(&self, command: &str) -> bool {
        self.allow_all || self.allowed.iter().any(|allowed| allowed == command)
    }

    /// Where the turn stands when it rests on a step that has not finished: stopped, if you stopped it.
    fn resting(&self, status: Status) -> Status {
        if self.stopped {
            Status::Stopped
        } else {
            status
        }
    }

    /// The steps that have started, each as far as it has got, and where the turn stands.
    fn progress(&self) -> (Vec<Shown>, Status) {
        if let Some(live) = &self.live {
            return live_progress(live, self.stopped);
        }
        let mut left = self.tick;
        let mut asked = 0;
        let mut shown = Vec::new();
        for (index, step) in self.steps.iter().enumerate() {
            if let Step::Ask { command, reason } = *step {
                // A command answered already keeps its answer, even once it would no longer ask.
                let answer = self.answers.get(asked).copied();
                if answer.is_none() && self.skips(command) {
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

    /// Moves the turn on one tick. Says whether it is still working.
    pub(crate) fn advance(&mut self) -> bool {
        if self.live.is_some() {
            return self.is_working();
        }
        if self.is_working() {
            self.tick += 1;
        }
        self.is_working()
    }

    /// Stops the turn where it is. A turn waiting on an answer stops too.
    pub(crate) fn stop(&mut self) {
        if matches!(self.status(), Status::Working | Status::Waiting) {
            self.stopped = true;
        }
    }

    /// Answers the command the turn is waiting on.
    pub(crate) fn answer(&mut self, answer: Answer) {
        if self.status() != Status::Waiting {
            return;
        }
        if answer == Answer::AlwaysAllow
            && let Some(Shown::Ask { command, .. }) = self.progress().0.pop()
        {
            self.allowed.push(command);
        }
        self.answers.push(answer);
    }

    /// Opens or closes a tool call's output.
    pub(crate) fn toggle(&mut self, step: usize) {
        match self.open.iter().position(|&open| open == step) {
            Some(at) => {
                self.open.remove(at);
            }
            None => self.open.push(step),
        }
    }

    /// Folds a run of steps to its summary, or unfolds it.
    pub(crate) fn fold(&mut self, run: usize) {
        match self.folded.iter().position(|&folded| folded == run) {
            Some(at) => {
                self.folded.remove(at);
            }
            None => self.folded.push(run),
        }
    }

    /// The diff of each edit that has finished, in order.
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

    /// Everything the agent said, as one piece of text to copy.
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

/// A live turn's parts as steps, and where it stands. Before the agent shows anything it is thinking.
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

/// How one part of a live turn shows: as text, a tool's row, or a request to approve.
fn part_row(step: usize, part: &Part) -> Shown {
    match part {
        Part::Reply { text, .. } => Shown::Text(text.clone()),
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
            // The engine keeps no path or command for these yet, so a known kind says only its verb.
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

/// The kind of row a tool the provider names gets.
fn tool_named(name: &str) -> Tool {
    match name {
        "Read" | "NotebookRead" => Tool::Read,
        "Grep" | "Glob" | "WebSearch" | "WebFetch" => Tool::Search,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => Tool::Changed,
        _ => Tool::Run,
    }
}

impl Turn {
    /// The request a live turn waits on, to send the user's answer to the engine.
    pub(crate) fn live_request(&self) -> Option<kratos_protocol::ApprovalId> {
        self.live
            .as_ref()?
            .parts
            .iter()
            .find_map(|part| match part {
                Part::Ask {
                    approval,
                    decided: None,
                    ..
                } => Some(approval.clone()),
                _ => None,
            })
    }
}

/// How long `ticks` lasts, in whole seconds, at least one.
fn seconds(ticks: u32) -> u32 {
    ((ticks * TICK.as_millis() as u32) / 1000).max(1)
}

/// The first `chars` characters of `text`.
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
    fn a_run_folds_and_unfolds() {
        let mut turn = Turn::finished(STEPS);
        turn.fold(0);
        assert_eq!(turn.folded, [0]);
        turn.fold(0);
        assert!(turn.folded.is_empty());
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
        assert_eq!(turn.allowed, ["rm -rf target"]);
        let mut next = Turn::new(ASKS);
        next.allowed = turn.allowed.clone();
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
}
