use super::*;

pub(crate) type OpenFile = Rc<dyn Fn(SharedString, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Open(SharedString),
    Toggle(usize),
    Fold(usize, bool),
    Answer(Answer),
    Copy,
    CopyText {
        key: SharedString,
        text: SharedString,
    },
    Retry,
    Edit,
}

pub(crate) fn copy_key(entry: usize) -> SharedString {
    format!("entry-{entry}").into()
}

pub(crate) type OnAct = Rc<dyn Fn(usize, Act, &mut Window, &mut App)>;

pub(crate) fn turn(turn: &Turn, entry: usize, last: bool, scope: &Scope) -> impl IntoElement {
    let (shown, status) = turn.progress();
    let moving = status == Status::Working;
    let group: SharedString = format!("turn-{entry}").into();
    let runs = runs(shown);
    let last_run = runs.len().saturating_sub(1);
    let parts: Vec<AnyElement> = runs
        .into_iter()
        .enumerate()
        .flat_map(|(index, (start, run))| {
            if run.iter().any(|step| matches!(step, Shown::Call { .. })) {
                let pace = match (moving, index == last_run) {
                    (false, _) => Pace::Resting,
                    (true, false) => Pace::Moving,
                    (true, true) => Pace::Live,
                };
                vec![steps(start, run, turn, entry, pace, scope)]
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
            thinking(seconds, done || !moving, scope.agent_color).into_any_element()
        }
        Shown::Call {
            step,
            tool,
            target,
            done,
            output,
        } => {
            let state = if done {
                CallState::Done {
                    output,
                    open: turn.is_step_open(step),
                }
            } else {
                CallState::Running {
                    moving,
                    color: scope.agent_color,
                }
            };
            call(tool, target, state, (entry, step), scope.act).into_any_element()
        }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pace {
    Resting,
    Moving,
    Live,
}

fn steps(
    start: usize,
    run: Vec<Shown>,
    turn: &Turn,
    entry: usize,
    pace: Pace,
    scope: &Scope,
) -> AnyElement {
    let moving = pace != Pace::Resting;
    let live = pace == Pace::Live;
    let open = turn.run_is_open(start, live);
    let count = run.len();
    let (title, detail) = run_summary(&run);
    let heading = if live {
        shimmer(title, scope.agent_color).into_any_element()
    } else {
        div()
            .text_color(theme::text_soft())
            .child(title)
            .into_any_element()
    };
    let act = scope.act.clone();
    let to = if open { 0.25 } else { 0. };
    let summary = status_row(
        Icon::CHEVRON_RIGHT
            .render(12., theme::text_muted())
            .with_animation(
                SharedString::from(format!("steps-turn-{entry}-{start}-{open}")),
                motion::appear(motion::QUICK_DURATION),
                move |chevron, turned| {
                    chevron.with_transformation(Transformation::rotate(percentage(to * turned)))
                },
            ),
    )
    .id((SharedString::from(format!("steps-{entry}")), start))
    .text_color(theme::text_muted())
    .cursor_pointer()
    .hover(|style| style.text_color(theme::text_soft()))
    .on_click(move |_, window, cx| act(entry, Act::Fold(start, !open), window, cx))
    .child(heading)
    .when(!detail.is_empty(), |row| {
        row.child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::text_faint())
                .child(format!("· {detail}")),
        )
    });
    let rows: Vec<AnyElement> = run
        .into_iter()
        .enumerate()
        .map(|(offset, step)| {
            let row = part(step, start + offset, turn, entry, moving, scope);
            motion::rise_in(
                branch(row, offset + 1 == count),
                (SharedString::from(format!("step-{entry}-{start}")), offset),
                offset,
            )
            .into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .child(summary)
        .when(open, |run| {
            run.child(
                div()
                    .ml(px(TREE_INSET))
                    .pl(px(BRANCH_REACH))
                    .pb(px(6.))
                    .flex()
                    .flex_col()
                    .children(rows),
            )
        })
        .into_any_element()
}

const TREE_INSET: f32 = ICON_COLUMN / 2. - 0.5;
const BRANCH_REACH: f32 = 22.;
const ELBOW_TOP: f32 = 4.;

fn branch(row: AnyElement, last: bool) -> Div {
    let line = theme::rule();
    let stem = div()
        .absolute()
        .left(px(-BRANCH_REACH))
        .top_0()
        .w(px(1.))
        .bg(line)
        .map(|stem| {
            if last {
                stem.h(px(ELBOW_TOP))
            } else {
                stem.bottom_0()
            }
        });
    let elbow = div()
        .absolute()
        .left(px(-BRANCH_REACH))
        .top(px(ELBOW_TOP))
        .w(px(BRANCH_REACH - 7.))
        .h(px(ROW_HEIGHT / 2. - ELBOW_TOP))
        .border_l_1()
        .border_b_1()
        .border_color(line)
        .rounded_bl(px(7.));
    div().relative().child(stem).child(elbow).child(row)
}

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

const ROW_HEIGHT: f32 = 26.;
const ICON_COLUMN: f32 = 24.;
const ORB_SIDE: f32 = 32.;
const ICON_SIDE: f32 = 13.;

fn thinking(seconds: u32, done: bool, color: Rgba) -> impl IntoElement {
    if done {
        status_row(Icon::THOUGHT.render(ICON_SIDE, theme::text_muted()))
            .text_color(theme::text_muted())
            .child(format!("Thought for {seconds}s"))
    } else {
        status_row(orb(Look::Reasoning, ORB_SIDE)).child(shimmer("Thinking", color))
    }
}

enum CallState {
    Running { moving: bool, color: Rgba },
    Done { output: SharedString, open: bool },
}

fn call(
    tool: Tool,
    target: SharedString,
    state: CallState,
    (entry, step): (usize, usize),
    act: &OnAct,
) -> impl IntoElement {
    let (running, finished) = tool.verbs();
    let icon = tool.icon().render(ICON_SIDE, theme::text_muted());
    let row = match state {
        CallState::Done { .. } => status_row(icon).child(finished),
        CallState::Running {
            moving: true,
            color,
        } => {
            let look = match tool {
                Tool::Search | Tool::Read => Look::Searching,
                Tool::Edit(_) | Tool::Changed | Tool::Run => Look::Working,
            };
            status_row(orb(look, ORB_SIDE)).child(shimmer(running, color))
        }
        CallState::Running { moving: false, .. } => status_row(icon).child(running),
    };
    let name = div()
        .id((SharedString::from(format!("target-{entry}")), step))
        .debug_selector(|| format!("target-{entry}-{step}"))
        .min_w_0()
        .truncate()
        .font_family(theme::MONO_FONT)
        .text_size(px(12.5))
        .text_color(theme::text_soft())
        .child(target.clone())
        .when(matches!(tool, Tool::Read | Tool::Edit(_)), |name| {
            let act = act.clone();
            name.cursor_pointer()
                .hover(|style| style.text_color(theme::text()).underline())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    act(entry, Act::Open(target.clone()), window, cx);
                })
        });
    let (edit, toggle_output) = match (tool, state) {
        (Tool::Edit(diff), CallState::Done { output, open }) => {
            (Some(diff), (!output.is_empty()).then_some((output, open)))
        }
        (_, CallState::Done { output, open }) => {
            (None, (!output.is_empty()).then_some((output, open)))
        }
        (_, CallState::Running { .. }) => (None, None),
    };
    let toggle = act.clone();
    let expanded = toggle_output
        .as_ref()
        .and_then(|(output, open)| open.then_some(output.clone()));
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            row.id((SharedString::from(format!("call-{entry}")), step))
                .text_color(theme::text_muted())
                .child(name)
                .children(edit.map(diff::counts))
                .when_some(toggle_output, |row, (_, open)| {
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
        .when_some(expanded, |call, output| {
            call.child(output_block(output, (entry, step)))
        })
}

fn output_block(output: SharedString, (entry, step): (usize, usize)) -> impl IntoElement {
    div().pl(px(ICON_COLUMN + 4.)).child(
        div()
            .id((SharedString::from(format!("output-{entry}")), step))
            .max_h(px(OUTPUT_HEIGHT))
            .overflow_scroll()
            .flex()
            .flex_col()
            .items_start()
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

    struct NarrowCall;

    impl Render for NarrowCall {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let act: OnAct = Rc::new(|_: usize, _: Act, _: &mut Window, _: &mut App| {});
            let row = call(
                Tool::Run,
                "cargo test -p kratos-app --all-targets -- --nocapture settings_page".into(),
                CallState::Done {
                    output: SharedString::default(),
                    open: false,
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
