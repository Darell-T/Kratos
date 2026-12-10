//! How an agent's turn is drawn: its steps, tool calls, requests, reply, and the actions under it.

use super::*;

/// What clicking a file in a turn does: the shell opens it in the side panel.
pub(crate) type OpenFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

/// What you can do to an entry of a thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    /// Open a file in the code sheet.
    Open(SharedString),
    /// Open or close a tool call's output.
    Toggle(usize),
    /// Fold or unfold a run of steps, named by the place of its first step.
    Fold(usize),
    Answer(Answer),
    /// Copy an entry's text.
    Copy,
    /// Copy some text, such as a code block's, under `key`, which shows a check for a moment.
    CopyText {
        key: SharedString,
        text: SharedString,
    },
    Retry,
    Edit,
}

/// The key a copied entry shows its check under.
pub(crate) fn copy_key(entry: usize) -> SharedString {
    format!("entry-{entry}").into()
}

/// The shell's handler for an act on the entry at an index.
pub(crate) type OnAct = Rc<dyn Fn(usize, Act, &mut Window, &mut App)>;

/// The turn as it stands: thinking, tool calls, requests and text in order, then what can be done with it once it is
/// over. `entry` is the turn's place in the thread; `last` says whether it is the newest turn, whose actions always
/// show.
pub(crate) fn turn(turn: &Turn, entry: usize, last: bool, scope: &Scope) -> impl IntoElement {
    let (shown, status) = turn.progress();
    // A stopped turn's unfinished step stays where it stopped, its icon still.
    let moving = status == Status::Working;
    let group: SharedString = format!("turn-{entry}").into();
    let parts: Vec<AnyElement> = runs(shown)
        .into_iter()
        .flat_map(|(start, run)| {
            if run.iter().any(|step| matches!(step, Shown::Call { .. })) {
                vec![steps(start, run, turn, entry, moving, scope)]
            } else {
                run.into_iter()
                    .enumerate()
                    .map(|(offset, step)| part(step, start + offset, turn, entry, moving, scope))
                    .collect()
            }
        })
        .collect();
    let over = matches!(status, Status::Done | Status::Stopped | Status::Denied);
    div()
        .id(("turn", entry))
        .group(group.clone())
        .flex()
        .flex_col()
        .gap(px(6.))
        .children(parts)
        .when(status == Status::Stopped, |turn| {
            turn.child(
                status_row(Icon::STOP.render(11., theme::text_faint()))
                    .text_color(theme::text_faint())
                    .child("Stopped"),
            )
        })
        .when(over, |turn| {
            turn.child(actions(
                entry,
                &[(Icon::COPY, Act::Copy), (Icon::RETRY, Act::Retry)],
                last,
                group,
                scope,
            ))
        })
}

/// One step of a turn as it shows. `index` is its place among the shown steps.
fn part(
    shown: Shown,
    index: usize,
    turn: &Turn,
    entry: usize,
    moving: bool,
    scope: &Scope,
) -> AnyElement {
    match shown {
        Shown::Thinking { seconds, done } => {
            thinking(seconds, done || !moving, scope.agent_color, (entry, index)).into_any_element()
        }
        Shown::Call {
            step,
            tool,
            target,
            done,
            output,
        } => call(
            Call {
                tool,
                target,
                done,
                moving,
                output,
                open: turn.open.contains(&step),
                color: scope.agent_color,
            },
            (entry, step),
            scope.act,
        )
        .into_any_element(),
        Shown::Ask {
            command,
            reason,
            answer,
        } => ask(command, reason, answer, (entry, index), scope.act),
        Shown::Text(text) => div()
            .py(px(4.))
            .child(markdown::render(&text, (entry, index), scope))
            .into_any_element(),
    }
}

/// A run of thinking and tool calls: a line saying how many steps it took, which folds the run away when clicked, and
/// the steps under it, their icons strung on a thin line like beads.
fn steps(
    start: usize,
    run: Vec<Shown>,
    turn: &Turn,
    entry: usize,
    moving: bool,
    scope: &Scope,
) -> AnyElement {
    let open = !turn.folded.contains(&start);
    let count = run.len();
    let act = scope.act.clone();
    let summary = status_row(
        if open {
            Icon::CHEVRON_DOWN
        } else {
            Icon::CHEVRON_RIGHT
        }
        .render(12., theme::text_muted()),
    )
    .id((SharedString::from(format!("steps-{entry}")), start))
    .text_color(theme::text_muted())
    .cursor_pointer()
    .hover(|style| style.text_color(theme::text_soft()))
    .on_click(move |_, window, cx| act(entry, Act::Fold(start), window, cx))
    .child(steps_summary(count));
    let rows: Vec<AnyElement> = run
        .into_iter()
        .enumerate()
        .map(|(offset, step)| {
            let row = part(step, start + offset, turn, entry, moving, scope);
            bead(row, (false, offset + 1 == count)).into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .child(bead(summary.into_any_element(), (true, !open)))
        .when(open, |run| run.children(rows))
        .into_any_element()
}

/// What a run's summary line says.
fn steps_summary(count: usize) -> String {
    match count {
        1 => "1 step".to_owned(),
        _ => format!("{count} steps"),
    }
}

/// The line that strings a run's icons together.
fn bead_line() -> Rgba {
    theme::rule()
}

/// How far the line reaches into a row, above and below its icon: it stops short of the icon by a small gap.
const BEAD_REACH: f32 = (ROW_HEIGHT - ICON_SIDE) / 2. - 3.;

/// A row of a run with its piece of the line: up from its icon unless it is `first`, and down from it unless it is
/// `last`.
fn bead(row: AnyElement, (first, last): (bool, bool)) -> Div {
    let line = || {
        div()
            .absolute()
            .left(px(ICON_COLUMN / 2. - 0.5))
            .w(px(1.))
            .bg(bead_line())
    };
    div()
        .relative()
        .when(!first, |bead| bead.child(line().top_0().h(px(BEAD_REACH))))
        .when(!last, |bead| {
            bead.child(line().top(px(ROW_HEIGHT - BEAD_REACH)).bottom_0())
        })
        .child(row)
}

/// A row of small buttons under an entry: always shown when `pinned`, and otherwise while the pointer is over
/// `group`. A copy button shows a check for a moment after it is pressed.
pub(crate) fn actions(
    entry: usize,
    buttons: &[(Icon, Act)],
    pinned: bool,
    group: SharedString,
    scope: &Scope,
) -> Div {
    let copied = scope.copied == Some(&copy_key(entry));
    div()
        .flex()
        .gap(px(2.))
        .when(!pinned && !copied, |row| {
            row.invisible().group_hover(group, |style| style.visible())
        })
        .children(
            buttons
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, (icon, what))| {
                    let act = scope.act.clone();
                    let icon = if copied && what == Act::Copy {
                        Icon::CHECK
                    } else {
                        icon
                    };
                    div()
                        .id((SharedString::from(format!("action-{entry}")), index))
                        .size(px(26.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::hover()))
                        .on_click(move |_, window, cx| act(entry, what.clone(), window, cx))
                        .child(icon.render(13., theme::text_muted()))
                }),
        )
}

/// A row of the turn's quieter parts: an icon or the working ring, then words.
fn status_row(icon: impl IntoElement) -> Div {
    div()
        .h(px(ROW_HEIGHT))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .child(
            div()
                .w(px(ICON_COLUMN))
                .flex()
                .justify_center()
                .items_center()
                .child(icon),
        )
}

/// A row's height, the column its icon or ring sits in, and the icon's size.
const ROW_HEIGHT: f32 = 26.;
const ICON_COLUMN: f32 = 24.;
/// The working mark's square. It is wider than the icon column and spills evenly past both sides, so the words
/// beside it stay lined up with the other rows.
const MARK_SIDE: f32 = 30.;
const ICON_SIDE: f32 = 13.;

fn thinking(seconds: u32, done: bool, color: Rgba, key: (usize, usize)) -> impl IntoElement {
    if done {
        status_row(Icon::THOUGHT.render(ICON_SIDE, theme::text_muted()))
            .text_color(theme::text_muted())
            .child(format!("Thought for {seconds}s"))
    } else {
        status_row(working(Mark::random(key), color, MARK_SIDE)).child(shimmer("Thinking", color))
    }
}

/// A tool call as it shows.
struct Call {
    tool: Tool,
    target: SharedString,
    done: bool,
    /// Whether the turn is still working, so an unfinished call is running rather than stopped.
    moving: bool,
    output: SharedString,
    open: bool,
    /// The agent's color, for the working star.
    color: Rgba,
}

/// A tool call: what it does to what. A file it read or edited opens in the side panel when clicked, as its diff if the
/// thread changed it, and a finished edit shows its counts. A finished call with output opens to show it.
fn call(call: Call, (entry, step): (usize, usize), act: &OnAct) -> impl IntoElement {
    let Call {
        tool,
        target,
        done,
        moving,
        output,
        open,
        color,
    } = call;
    let (running, finished) = tool.verbs();
    let icon = tool.icon().render(ICON_SIDE, theme::text_muted());
    let row = match (done, moving) {
        (true, _) => status_row(icon).child(finished),
        (false, true) => status_row(working(Mark::random((entry, step)), color, MARK_SIDE))
            .child(shimmer(running, color)),
        (false, false) => status_row(icon).child(running),
    };
    let is_file = matches!(tool, Tool::Read | Tool::Edit(_));
    let name = div()
        .id((SharedString::from(format!("target-{entry}")), step))
        .debug_selector(|| format!("target-{entry}-{step}"))
        .min_w_0()
        .truncate()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .text_color(theme::text_soft())
        .child(target.clone())
        .when(is_file, |name| {
            let act = act.clone();
            name.cursor_pointer()
                .hover(|style| style.text_color(theme::text()).underline())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    act(entry, Act::Open(target.clone()), window, cx);
                })
        });
    let edit = match tool {
        Tool::Edit(diff) if done => Some(diff),
        _ => None,
    };
    let opens = done && !output.is_empty();
    let toggle = act.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            row.id((SharedString::from(format!("call-{entry}")), step))
                .text_color(theme::text_muted())
                .child(name)
                .children(edit.map(diff::counts))
                .when(opens, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.text_color(theme::text_soft()))
                        .on_click(move |_, window, cx| toggle(entry, Act::Toggle(step), window, cx))
                        .child(
                            if open {
                                Icon::CHEVRON_DOWN
                            } else {
                                Icon::CHEVRON_RIGHT
                            }
                            .render(11., theme::text_faint()),
                        )
                }),
        )
        .when(opens && open, |call| {
            call.child(output_block(output, (entry, step)))
        })
}

/// What a tool gave back, in a quiet scrolling block under its row.
fn output_block(output: SharedString, (entry, step): (usize, usize)) -> impl IntoElement {
    div().pl(px(ICON_COLUMN + 4.)).child(
        div()
            .id((SharedString::from(format!("output-{entry}")), step))
            .max_h(px(OUTPUT_HEIGHT))
            .overflow_y_scroll()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::ink(0.05))
            .bg(theme::well(0.6))
            .font_family(theme::MONO_FONT)
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(theme::text_soft())
            .children(
                output
                    .lines()
                    .map(|line| div().whitespace_nowrap().child(line.to_owned())),
            ),
    )
}

/// A command the agent asks to run: a card with the command and the choices while it waits, then a quiet row saying
/// what you chose.
fn ask(
    command: SharedString,
    reason: SharedString,
    answer: Option<Answer>,
    (entry, index): (usize, usize),
    act: &OnAct,
) -> AnyElement {
    if let Some(answer) = answer {
        let (icon, said) = match answer {
            Answer::Allow => (Icon::CHECK, "Allowed"),
            Answer::AlwaysAllow => (Icon::CHECK, "Always allowed"),
            Answer::Deny => (Icon::X, "Denied"),
        };
        return status_row(icon.render(12., theme::text_muted()))
            .text_color(theme::text_muted())
            .child(said)
            .child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(12.5))
                    .text_color(theme::text_soft())
                    .child(command),
            )
            .into_any_element();
    }
    let button = |label: &'static str, answer: Answer, primary: bool| {
        let act = act.clone();
        div()
            .id((
                SharedString::from(format!("answer-{entry}-{index}")),
                answer as usize,
            ))
            .h(px(30.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(12.5))
            .map(|button| {
                if primary {
                    button
                        .bg(theme::text())
                        .text_color(theme::window())
                        .hover(|style| style.bg(theme::text_soft()))
                } else {
                    button
                        .bg(theme::on_glass())
                        .text_color(theme::text_soft())
                        .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
                }
            })
            .on_click(move |_, window, cx| act(entry, Act::Answer(answer), window, cx))
            .child(label)
    };
    div()
        .my(px(4.))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::ink(0.12))
        .bg(theme::card())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(Icon::SHIELD.render(14., theme::text_soft()))
                .child(div().text_color(theme::text()).child("Run this command?"))
                .child(div().text_color(theme::text_muted()).child(reason)),
        )
        .child(
            div()
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(theme::well(0.7))
                .font_family(theme::MONO_FONT)
                .text_size(px(12.5))
                .text_color(theme::text())
                .child(format!("$ {command}")),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(button("Allow", Answer::Allow, true))
                .child(button(
                    "Always allow in this thread",
                    Answer::AlwaysAllow,
                    false,
                ))
                .child(div().flex_1())
                .child(button("Deny", Answer::Deny, false)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext};

    use super::*;

    #[test]
    fn counts_steps_in_words() {
        assert_eq!(steps_summary(1), "1 step");
        assert_eq!(steps_summary(4), "4 steps");
    }

    /// A finished command in a column narrower than the command.
    struct NarrowCall;

    impl Render for NarrowCall {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let act: OnAct = Rc::new(|_: usize, _: Act, _: &mut Window, _: &mut App| {});
            let row = call(
                Call {
                    tool: Tool::Run,
                    target: "cargo test -p kratos-app --all-targets -- --nocapture settings_page"
                        .into(),
                    done: true,
                    moving: false,
                    output: SharedString::default(),
                    open: false,
                    color: theme::accent(),
                },
                (0, 0),
                &act,
            );
            div().w(px(320.)).child(row)
        }
    }

    #[gpui::test]
    fn a_long_command_stays_on_its_row_and_is_cut_short(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| NarrowCall);
        let name = cx.debug_bounds("target-0-0").expect("the command is drawn");
        assert!(
            name.size.height <= px(ROW_HEIGHT),
            "the command takes {:?}, taller than its row",
            name.size.height
        );
        assert!(
            name.right() <= px(320.),
            "the command ends at {:?}",
            name.right()
        );
    }
}
