//! Updates for the agents' command-line programs: which ones have a newer version, and installing it with each
//! program's own update command. A pill at the window's top right says how many there are and opens into a list.
//! The checks run once when the window opens, off the window's thread.

use std::{f32::consts::PI, path::Path};

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Transformation, Window, div, px, radians,
};
use serde::Deserialize;

use crate::{
    assets::Icon,
    cli::{self, CommandError},
    composer,
    frost::frosted,
    motion::Presence,
    provider::Provider,
    theme,
};

const HEADER: f32 = 38.;
const ROW: f32 = 60.;
const CLOSED_WIDTH: f32 = 344.;
const OPEN_WIDTH: f32 = 400.;
const MARK: f32 = 22.;
/// How far each mark in the closed pill tucks under the one before it.
const MARK_TUCK: f32 = 8.;
const RADIUS: f32 = 12.;

/// An agent whose program Kratos runs, and can update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    ClaudeCode,
    Codex,
    Grok,
}

impl Agent {
    const ALL: [Self; 3] = [Self::ClaudeCode, Self::Codex, Self::Grok];

    fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Grok => "Grok",
        }
    }

    fn provider(self) -> Provider {
        match self {
            Self::ClaudeCode => Provider::Claude,
            Self::Codex => Provider::OpenAi,
            Self::Grok => Provider::Grok,
        }
    }

    /// The names to start the program by. npm installs a program on Windows as a `.cmd` file, which only starts when
    /// it is named in full.
    fn programs(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["claude", "claude.cmd"],
            Self::Codex => &["codex", "codex.cmd"],
            Self::Grok => &["grok", "grok.cmd"],
        }
    }

    /// The installed and the newest version, or nothing when the program is missing or a check fails.
    fn check(self) -> Option<Versions> {
        let from_npm = |package| {
            Some(Versions {
                installed: version_in(&self.run(&["--version"]).ok()?)?,
                latest: version_in(
                    &run_first(&["npm", "npm.cmd"], &["view", package, "version"]).ok()?,
                )?,
            })
        };
        match self {
            Self::ClaudeCode => from_npm("@anthropic-ai/claude-code"),
            Self::Codex => from_npm("@openai/codex"),
            Self::Grok => grok_versions(&self.run(&["update", "--check", "--json"]).ok()?),
        }
    }

    /// Installs the newest version with the program's own `update` command.
    fn update(self) -> Result<(), CommandError> {
        self.run(&["update"]).map(drop)
    }

    fn run(self, args: &[&str]) -> Result<String, CommandError> {
        run_first(self.programs(), args)
    }
}

/// Runs the first of `programs` that is installed.
fn run_first(programs: &[&'static str], args: &[&str]) -> Result<String, CommandError> {
    let mut result = Err(CommandError::Missing(programs[0]));
    for program in programs {
        result = cli::run(program, Path::new("."), args);
        if !matches!(result, Err(CommandError::Missing(_))) {
            break;
        }
    }
    result.map_err(|error| match error {
        CommandError::Missing(_) => CommandError::Missing(programs[0]),
        error => error,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Versions {
    installed: String,
    latest: String,
}

impl Versions {
    /// Whether the newest version is past the installed one, comparing each dotted number in turn.
    fn behind(&self) -> bool {
        let numbers = |version: &str| -> Vec<u64> {
            version
                .split('.')
                .map(|part| {
                    let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                    digits.parse().unwrap_or(0)
                })
                .collect()
        };
        numbers(&self.latest) > numbers(&self.installed)
    }
}

/// The first word of `text` that reads as a version: it starts with a digit and holds a dot.
fn version_in(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()) && word.contains('.'))
        .map(str::to_owned)
}

/// What `grok update --check --json` prints.
fn grok_versions(json: &str) -> Option<Versions> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Check {
        current_version: String,
        latest_version: String,
    }
    let check: Check = serde_json::from_str(json.trim()).ok()?;
    Some(Versions {
        installed: check.current_version,
        latest: check.latest_version,
    })
}

/// Where one agent's update stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Ready,
    Installing,
    Done,
    Failed(SharedString),
}

#[derive(Clone, Debug)]
struct Pending {
    agent: Agent,
    versions: Versions,
    step: Step,
}

/// Checks every agent at once, and keeps those with a newer version.
fn check_all() -> Vec<Pending> {
    std::thread::scope(|scope| {
        let checks = Agent::ALL.map(|agent| scope.spawn(move || (agent, agent.check())));
        checks
            .into_iter()
            .filter_map(|check| check.join().ok())
            .filter_map(|(agent, versions)| {
                let versions = versions.filter(Versions::behind)?;
                Some(Pending {
                    agent,
                    versions,
                    step: Step::Ready,
                })
            })
            .collect()
    })
}

/// The pill, and the list it opens into.
pub(crate) struct Updates {
    rows: Vec<Pending>,
    open: Presence,
    dismissed: bool,
    work: Option<Task<()>>,
}

impl Updates {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let check = cx.spawn(async move |updates, cx| {
            let rows = cx.background_spawn(async { check_all() }).await;
            updates
                .update(cx, |updates, cx| {
                    updates.rows = rows;
                    cx.notify();
                })
                .ok();
        });
        Self {
            rows: Vec::new(),
            open: Presence::new(false),
            dismissed: false,
            work: Some(check),
        }
    }

    /// Installs the updates for `agents` one after another, each shown as it goes.
    fn install(&mut self, agents: Vec<Agent>, cx: &mut Context<Self>) {
        for row in &mut self.rows {
            if agents.contains(&row.agent) {
                row.step = Step::Installing;
            }
        }
        cx.notify();
        self.work = Some(cx.spawn(async move |updates, cx| {
            for agent in agents {
                let result = cx.background_spawn(async move { agent.update() }).await;
                let step = match result {
                    Ok(()) => Step::Done,
                    Err(error) => Step::Failed(error.to_string().into()),
                };
                let updated = updates.update(cx, |updates, cx| {
                    if let Some(row) = updates.rows.iter_mut().find(|row| row.agent == agent) {
                        row.step = step;
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
    }

    /// The agents whose update can start now.
    fn ready(&self) -> Vec<Agent> {
        self.rows
            .iter()
            .filter(|row| matches!(row.step, Step::Ready | Step::Failed(_)))
            .map(|row| row.agent)
            .collect()
    }

    fn header(&self, opened: f32, cx: &mut Context<Self>) -> Div {
        let count = self.rows.len();
        let title = if count == 1 {
            "1 agent update".to_owned()
        } else {
            format!("{count} agent updates")
        };
        let ready = self.ready();
        let marks = self.rows.iter().enumerate().map(|(index, row)| {
            let provider = row.agent.provider();
            div()
                .when(index > 0, |mark| mark.ml(px(-MARK_TUCK)))
                .size(px(MARK))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::ink(0.1))
                .bg(theme::floating())
                .child(provider.mark().render(12., provider.tint()))
        });
        let width = (MARK - MARK_TUCK) * count as f32 + MARK_TUCK + 8.;
        let chevron = Icon::CHEVRON_DOWN
            .render(12., theme::text_muted())
            .with_transformation(Transformation::rotate(radians(PI * (1. - opened))));
        div()
            .h(px(HEADER))
            .flex_none()
            .pl(px(10.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .w(px(width * (1. - opened)))
                    .flex_none()
                    .overflow_hidden()
                    .opacity(1. - opened)
                    .flex()
                    .children(marks),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!ready.is_empty(), |header| {
                header.child(
                    pill_button("update-all", "Update all", false).on_click(cx.listener(
                        move |updates, _, _, cx| {
                            updates.install(ready.clone(), cx);
                        },
                    )),
                )
            })
            .child(
                icon_button("updates-open")
                    .on_click(cx.listener(|updates, _, _, cx| {
                        let open = !updates.open.shown();
                        updates.open.follow(open);
                        cx.notify();
                    }))
                    .child(chevron),
            )
            .child(
                icon_button("updates-dismiss")
                    .on_click(cx.listener(|updates, _, _, cx| {
                        updates.dismissed = true;
                        cx.notify();
                    }))
                    .child(Icon::X.render(11., theme::text_muted())),
            )
    }

    fn row(&self, index: usize, row: &Pending, cx: &mut Context<Self>) -> Div {
        let provider = row.agent.provider();
        let Versions { installed, latest } = &row.versions;
        let (detail, color): (SharedString, _) = match &row.step {
            Step::Ready => (
                format!("{installed} → {latest}").into(),
                theme::text_muted(),
            ),
            Step::Installing => ("Updating…".into(), theme::text_muted()),
            Step::Done => (format!("Updated to {latest}").into(), theme::green()),
            Step::Failed(why) => (why.clone(), theme::coral()),
        };
        let label = match row.step {
            Step::Ready => Some("Update"),
            Step::Failed(_) => Some("Retry"),
            Step::Installing | Step::Done => None,
        };
        let agent = row.agent;
        div()
            .h(px(ROW))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .when(index > 0, |line| {
                line.border_t_1().border_color(theme::divider())
            })
            .child(provider.mark().render(18., provider.tint()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(agent.name()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(color)
                            .truncate()
                            .child(detail),
                    ),
            )
            .children(label.map(|label| {
                pill_button(("update", index), label, true).on_click(
                    cx.listener(move |updates, _, _, cx| updates.install(vec![agent], cx)),
                )
            }))
    }
}

impl Render for Updates {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = self.rows.iter().any(|row| row.step != Step::Done);
        if self.dismissed || !waiting {
            return div();
        }
        let opened = self.open.amount(window);
        let rows: Vec<Div> = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.row(index, row, cx))
            .collect();
        let list_height = ROW * rows.len() as f32 + 1.;
        div().child(frosted(
            RADIUS,
            div()
                .w(px(CLOSED_WIDTH + (OPEN_WIDTH - CLOSED_WIDTH) * opened))
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(theme::glass_rim())
                .bg(theme::floating())
                .shadow(vec![composer::shadow()])
                .child(self.header(opened, cx))
                .child(
                    div()
                        .h(px(list_height * opened))
                        .overflow_hidden()
                        .opacity(opened)
                        .child(
                            div()
                                .w(px(OPEN_WIDTH - 2.))
                                .border_t_1()
                                .border_color(theme::divider())
                                .flex()
                                .flex_col()
                                .children(rows),
                        ),
                ),
        ))
    }
}

fn icon_button(id: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|style| style.bg(theme::hover()))
}

/// A small rounded button: light on dark when `strong`, as each row's own button is.
fn pill_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    strong: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .map(|button| {
            if strong {
                button
                    .bg(theme::text())
                    .text_color(theme::current().background)
                    .hover(|style| style.opacity(0.85))
            } else {
                button
                    .bg(theme::ink(0.1))
                    .hover(|style| style.bg(theme::ink(0.16)))
            }
        })
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_program_prints_its_version_its_own_way() {
        assert_eq!(
            version_in("2.1.329 (Claude Code)").as_deref(),
            Some("2.1.329")
        );
        assert_eq!(
            version_in("codex-cli 0.170.0\n").as_deref(),
            Some("0.170.0")
        );
        assert_eq!(version_in("2.1.337\n").as_deref(), Some("2.1.337"));
        assert_eq!(version_in("command not found"), None);
    }

    #[test]
    fn grok_says_both_versions_in_its_check() {
        let json =
            r#"{"currentVersion":"1.0.92","latestVersion":"1.0.104","updateAvailable":true}"#;
        assert_eq!(
            grok_versions(json),
            Some(Versions {
                installed: "1.0.92".into(),
                latest: "1.0.104".into(),
            })
        );
        assert_eq!(grok_versions("not json"), None);
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        let versions = |installed: &str, latest: &str| Versions {
            installed: installed.into(),
            latest: latest.into(),
        };
        assert!(versions("1.0.92", "1.0.104").behind(), "104 is past 92");
        assert!(versions("0.170.0", "0.174.0").behind());
        assert!(!versions("2.1.337", "2.1.337").behind(), "the same version");
        assert!(
            !versions("2.1.400", "2.1.337").behind(),
            "newer than the registry"
        );
    }

    #[test]
    fn a_missing_program_is_named_by_its_plain_name() {
        let error = run_first(&["kratos-no-such", "kratos-no-such.cmd"], &[]).unwrap_err();
        assert_eq!(error, CommandError::Missing("kratos-no-such"));
    }
}
