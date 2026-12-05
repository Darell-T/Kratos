//! An agent's turn in a thread: its thinking, its tool calls, and its reply, shown as they arrive. Until the engine
//! streams real turns, a sample turn plays back on a timer, one tick at a time.

use std::{rc::Rc, time::Duration};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use crate::{
    assets::Icon,
    diff::{self, Diff},
    orb::orb,
    ring::spinner,
    theme,
};

/// How often a playing turn moves on.
pub(crate) const TICK: Duration = Duration::from_millis(40);
/// How many characters of a reply arrive each tick.
const CHARS_PER_TICK: usize = 4;

/// A tool an agent calls, with what it reports once done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Search,
    Read,
    Edit(&'static Diff),
    Run,
}

impl Tool {
    /// What the call row says while the tool runs, and once it is done.
    fn verbs(self) -> (&'static str, &'static str) {
        match self {
            Self::Search => ("Searching", "Searched"),
            Self::Read => ("Reading", "Read"),
            Self::Edit(_) => ("Editing", "Edited"),
            Self::Run => ("Running", "Ran"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Search => Icon::SEARCH,
            Self::Read => Icon::FILE,
            Self::Edit(_) => Icon::PEN,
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
    },
    Say(&'static str),
}

impl Step {
    /// How many ticks the step takes to play.
    fn ticks(&self) -> u32 {
        match self {
            Self::Think { ticks } | Self::Call { ticks, .. } => *ticks,
            Self::Say(text) => text.chars().count().div_ceil(CHARS_PER_TICK) as u32,
        }
    }
}

/// A sample turn until the engine streams real ones.
pub(crate) const SAMPLE: &[Step] = &[
    Step::Think { ticks: 30 },
    Step::Call {
        tool: Tool::Search,
        target: "sidebar width",
        ticks: 14,
    },
    Step::Call {
        tool: Tool::Read,
        target: "crates/kratos-app/src/sidebar.rs",
        ticks: 10,
    },
    Step::Call {
        tool: Tool::Read,
        target: "crates/kratos-app/src/shell.rs",
        ticks: 10,
    },
    Step::Say(
        "The sidebar's card has no minimum width, so on a narrow window its contents push past the column \
         instead of shrinking. I'll let the card shrink and cut long thread titles short.",
    ),
    Step::Call {
        tool: Tool::Edit(&diff::SAMPLE),
        target: "crates/kratos-app/src/sidebar.rs",
        ticks: 18,
    },
    Step::Call {
        tool: Tool::Run,
        target: "cargo test -p kratos-app",
        ticks: 60,
    },
    Step::Say(
        "Done. The sidebar now shrinks with the window, and long titles end in an ellipsis instead of \
         running past it. All 12 tests pass.",
    ),
];

/// A step as it shows at one moment of the turn.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Thinking {
        seconds: u32,
        done: bool,
    },
    Call {
        tool: Tool,
        target: &'static str,
        done: bool,
    },
    Text(&'static str),
}

/// An agent's turn: its steps and how far it has played.
pub(crate) struct Turn {
    steps: &'static [Step],
    tick: u32,
}

impl Turn {
    pub(crate) fn new(steps: &'static [Step]) -> Self {
        Self { steps, tick: 0 }
    }

    fn length(&self) -> u32 {
        self.steps.iter().map(Step::ticks).sum()
    }

    pub(crate) fn is_working(&self) -> bool {
        self.tick < self.length()
    }

    /// Moves the turn on one tick. Says whether it is still working.
    pub(crate) fn advance(&mut self) -> bool {
        if self.is_working() {
            self.tick += 1;
        }
        self.is_working()
    }

    /// The diff of each edit that has finished, in order.
    pub(crate) fn edits(&self) -> impl Iterator<Item = &'static Diff> {
        self.shown().into_iter().filter_map(|shown| match shown {
            Shown::Call {
                tool: Tool::Edit(diff),
                done: true,
                ..
            } => Some(diff),
            _ => None,
        })
    }

    /// The steps that have started, each as far as it has got.
    fn shown(&self) -> Vec<Shown> {
        let mut start = 0;
        let mut shown = Vec::new();
        for step in self.steps {
            if start > self.tick {
                break;
            }
            let length = step.ticks();
            let played = (self.tick - start).min(length);
            let done = played == length;
            shown.push(match *step {
                Step::Think { .. } => Shown::Thinking {
                    seconds: seconds(played),
                    done,
                },
                Step::Call { tool, target, .. } => Shown::Call { tool, target, done },
                Step::Say(text) => Shown::Text(prefix(text, played as usize * CHARS_PER_TICK)),
            });
            start += length;
        }
        shown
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

/// What clicking a file in a turn does: the shell opens it in the side panel.
pub(crate) type OpenFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// The turn as it stands: thinking, tool calls and text in order. `id` tells this turn's clickable parts from other
/// turns'.
pub(crate) fn turn(turn: &Turn, id: usize, open: &OpenFile) -> impl IntoElement {
    div()
        .id(("turn", id))
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(turn.shown().into_iter().enumerate().map(|(index, shown)| {
            match shown {
                Shown::Thinking { seconds, done } => thinking(seconds, done).into_any_element(),
                Shown::Call { tool, target, done } => {
                    call(tool, target, done, index, open).into_any_element()
                }
                Shown::Text(text) => div()
                    .py(px(6.))
                    .text_size(px(14.5))
                    .line_height(px(23.))
                    .child(text)
                    .into_any_element(),
            }
        }))
}

/// A row of the turn's quieter parts: an icon or spinner, then words.
fn status_row(icon: impl IntoElement) -> Div {
    div()
        .h(px(26.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .child(div().w(px(14.)).flex().justify_center().child(icon))
}

fn thinking(seconds: u32, done: bool) -> impl IntoElement {
    if done {
        status_row(Icon::CHEVRON_RIGHT.render(12., theme::text_muted()))
            .text_color(theme::text_muted())
            .child(format!("Thought for {seconds}s"))
    } else {
        status_row(orb())
            .text_color(theme::text_muted())
            .child("Thinking")
    }
}

/// A tool call: what it does to what. A file it read or edited opens in the side panel when clicked, as its diff if the
/// thread changed it, and a finished edit shows its counts.
fn call(
    tool: Tool,
    target: &'static str,
    done: bool,
    index: usize,
    open: &OpenFile,
) -> impl IntoElement {
    let (running, finished) = tool.verbs();
    let row = if done {
        status_row(tool.icon().render(13., theme::text_muted())).child(finished)
    } else {
        status_row(spinner()).child(running)
    };
    let is_file = matches!(tool, Tool::Read | Tool::Edit(_));
    let name = div()
        .id(("target", index))
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .text_color(theme::text_soft())
        .child(target)
        .when(is_file, |name| {
            let open = open.clone();
            name.cursor_pointer()
                .hover(|style| style.text_color(theme::text()).underline())
                .on_click(move |_, window, cx| open(target.into(), window, cx))
        });
    let edit = match tool {
        Tool::Edit(diff) if done => Some(diff),
        _ => None,
    };
    row.text_color(theme::text_muted())
        .child(name)
        .children(edit.map(diff::counts))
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
        },
        Step::Say("Tests pass."),
    ];

    fn at(tick: u32) -> Vec<Shown> {
        let mut turn = Turn::new(STEPS);
        for _ in 0..tick {
            turn.advance();
        }
        turn.shown()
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
                    tool: Tool::Run,
                    target: "cargo test",
                    done: false
                },
            ]
        );
    }

    #[test]
    fn the_reply_arrives_a_few_characters_a_tick() {
        assert_eq!(at(62)[2], Shown::Text("Tests pa"));
    }

    #[test]
    fn a_finished_turn_shows_everything_and_stops() {
        let mut turn = Turn::new(STEPS);
        while turn.advance() {}
        assert!(!turn.is_working());
        assert_eq!(turn.shown()[2], Shown::Text("Tests pass."));
        assert!(!turn.advance(), "a finished turn stays finished");
    }
}
