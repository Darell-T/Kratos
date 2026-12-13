mod check;

use std::{collections::VecDeque, f32::consts::PI, time::Duration};

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Task, Transformation, Window, div,
    px, radians,
};

use self::check::{AgentCli, VersionPair, check_all_agents};
use crate::{
    assets::Icon,
    cli::CommandError,
    frost::{floating_card, floating_shadow},
    motion::Presence,
    theme,
    ui::icon_button,
    working::shimmer,
};

const DONE_LINGER: Duration = Duration::from_millis(2400);
const HEADER_HEIGHT: f32 = 38.;
const ROW_HEIGHT: f32 = 60.;
const CLOSED_WIDTH: f32 = 344.;
const OPEN_WIDTH: f32 = 400.;
const BADGE_SIZE: f32 = 22.;
const BADGE_OVERLAP: f32 = 8.;
const CORNER_RADIUS: f32 = 12.;

#[derive(Clone, Debug, PartialEq, Eq)]
enum InstallStatus {
    Available,
    Installing,
    Installed,
    Failed(SharedString),
}

impl InstallStatus {
    fn is_ready(&self) -> bool {
        matches!(self, Self::Available | Self::Failed(_))
    }
}

#[derive(Clone, Debug)]
struct UpdateEntry {
    agent: AgentCli,
    versions: VersionPair,
    status: InstallStatus,
}

enum Dismissal {
    Shown,
    Leaving { _timer: Task<()> },
    Dismissed,
}

#[derive(Clone, Copy)]
enum ButtonEmphasis {
    Secondary,
    Primary,
}

pub(crate) struct UpdateBanner {
    entries: Vec<UpdateEntry>,
    expand_transition: Presence,
    dismissal: Dismissal,
    _check_task: Option<Task<()>>,
    pending_installs: VecDeque<AgentCli>,
    install_task: Option<Task<()>>,
    installer: fn(AgentCli) -> Result<(), CommandError>,
}

impl UpdateBanner {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let check_task = cx.spawn(async move |banner, cx| {
            let found = cx.background_spawn(async { check_all_agents() }).await;
            banner
                .update(cx, |banner, cx| {
                    banner.entries = found
                        .into_iter()
                        .map(|(agent, versions)| UpdateEntry {
                            agent,
                            versions,
                            status: InstallStatus::Available,
                        })
                        .collect();
                    cx.notify();
                })
                .ok();
        });
        Self {
            entries: Vec::new(),
            expand_transition: Presence::new(false),
            dismissal: Dismissal::Shown,
            _check_task: Some(check_task),
            pending_installs: VecDeque::new(),
            install_task: None,
            installer: AgentCli::install_update,
        }
    }

    fn install_all(&mut self, cx: &mut Context<Self>) {
        let ready = self.ready_agents();
        self.enqueue_agents(ready, cx);
    }

    fn enqueue_agents(
        &mut self,
        agents: impl IntoIterator<Item = AgentCli>,
        cx: &mut Context<Self>,
    ) {
        let mut added = false;
        for agent in agents {
            let Some(entry) = self.entries.iter_mut().find(|entry| entry.agent == agent) else {
                continue;
            };
            if !entry.status.is_ready() {
                continue;
            }
            entry.status = InstallStatus::Installing;
            if !self.pending_installs.contains(&agent) {
                self.pending_installs.push_back(agent);
            }
            added = true;
        }
        if !added {
            return;
        }
        cx.notify();
        if self.install_task.is_none() {
            self.run_install_queue(cx);
        }
    }

    fn run_install_queue(&mut self, cx: &mut Context<Self>) {
        let installer = self.installer;
        self.install_task = Some(cx.spawn(async move |banner, cx| {
            loop {
                let next = banner
                    .update(cx, |banner, _| banner.pending_installs.pop_front())
                    .ok()
                    .flatten();
                let Some(agent) = next else {
                    banner.update(cx, |banner, cx| banner.finish_queue(cx)).ok();
                    return;
                };
                let result = cx.background_spawn(async move { installer(agent) }).await;
                let status = match result {
                    Ok(()) => InstallStatus::Installed,
                    Err(error) => InstallStatus::Failed(error.to_string().into()),
                };
                let failed = matches!(status, InstallStatus::Failed(_));
                let updated = banner.update(cx, |banner, cx| {
                    if failed {
                        banner.expand_transition.set_visible(true);
                    }
                    if let Some(entry) =
                        banner.entries.iter_mut().find(|entry| entry.agent == agent)
                    {
                        entry.status = status;
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        }));
    }

    fn finish_queue(&mut self, cx: &mut Context<Self>) {
        self.install_task = None;
        if self.remaining_count() > 0 {
            return;
        }
        self.dismissal = Dismissal::Leaving {
            _timer: cx.spawn(async move |banner, cx| {
                cx.background_executor().timer(DONE_LINGER).await;
                banner
                    .update(cx, |banner, cx| {
                        banner.dismissal = Dismissal::Dismissed;
                        cx.notify();
                    })
                    .ok();
            }),
        };
    }

    fn title(&self) -> String {
        if let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.status == InstallStatus::Installing)
        {
            return format!("Updating {}…", entry.agent.name());
        }
        let failed = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.status, InstallStatus::Failed(_)))
            .count();
        match (failed, self.remaining_count()) {
            (0, 0) => "Agents up to date".to_owned(),
            (0, 1) => "1 agent update".to_owned(),
            (0, count) => format!("{count} agent updates"),
            (1, _) => "1 update failed".to_owned(),
            (failed, _) => format!("{failed} updates failed"),
        }
    }

    fn ready_agents(&self) -> Vec<AgentCli> {
        self.entries
            .iter()
            .filter(|entry| entry.status.is_ready())
            .map(|entry| entry.agent)
            .collect()
    }

    fn remaining_entries(&self) -> impl Iterator<Item = &UpdateEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.status != InstallStatus::Installed)
    }

    fn remaining_count(&self) -> usize {
        self.remaining_entries().count()
    }

    fn render_header(&self, expand_progress: f32, cx: &mut Context<Self>) -> Div {
        let count = self.remaining_count();
        let title = self.title();
        let has_ready = self.entries.iter().any(|entry| entry.status.is_ready());
        let badges = self.remaining_entries().enumerate().map(|(index, entry)| {
            let provider = entry.agent.provider();
            div()
                .when(index > 0, |badge| badge.ml(px(-BADGE_OVERLAP)))
                .size(px(BADGE_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme::ink(0.1))
                .bg(theme::floating())
                .child(provider.mark().render(12., provider.tint()))
        });
        let badges_width = (BADGE_SIZE - BADGE_OVERLAP) * count as f32 + BADGE_OVERLAP + 8.;
        let chevron = Icon::CHEVRON_DOWN
            .render(12., theme::text_muted())
            .with_transformation(Transformation::rotate(radians(chevron_rotation(
                expand_progress,
            ))));
        div()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .pl(px(10.))
            .pr(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .w(px(badges_width * (1. - expand_progress)))
                    .flex_none()
                    .overflow_hidden()
                    .opacity(1. - expand_progress)
                    .flex()
                    .children(badges),
            )
            .when(count == 0, |header| {
                header.child(Icon::CHECK.render(13., theme::green()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(has_ready, |header| {
                header.child(
                    action_button("update-all", "Update all", ButtonEmphasis::Secondary)
                        .on_click(cx.listener(|banner, _, _, cx| banner.install_all(cx))),
                )
            })
            .child(
                icon_button("updates-open", 24., 6.)
                    .on_click(cx.listener(|banner, _, _, cx| {
                        let open = !banner.expand_transition.is_visible();
                        banner.expand_transition.set_visible(open);
                        cx.notify();
                    }))
                    .child(chevron),
            )
            .child(
                icon_button("updates-dismiss", 24., 6.)
                    .on_click(cx.listener(|banner, _, _, cx| {
                        banner.dismissal = Dismissal::Dismissed;
                        cx.notify();
                    }))
                    .child(Icon::X.render(11., theme::text_muted())),
            )
    }
}

impl Render for UpdateBanner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.dismissal, Dismissal::Dismissed) || self.entries.is_empty() {
            return div();
        }
        let expand_progress = self.expand_transition.progress(window);
        let rows: Vec<Div> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| render_row(index, entry, cx))
            .collect();
        let list_height = ROW_HEIGHT * rows.len() as f32 + 1.;
        div().occlude().child(floating_card(
            CORNER_RADIUS,
            floating_shadow(),
            div()
                .w(px(
                    CLOSED_WIDTH + (OPEN_WIDTH - CLOSED_WIDTH) * expand_progress
                ))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.render_header(expand_progress, cx))
                .child(
                    div()
                        .h(px(list_height * expand_progress))
                        .overflow_hidden()
                        .opacity(expand_progress)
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

fn render_row(index: usize, entry: &UpdateEntry, cx: &mut Context<UpdateBanner>) -> Div {
    let provider = entry.agent.provider();
    let VersionPair { installed, latest } = &entry.versions;
    let (detail, detail_color): (SharedString, _) = match &entry.status {
        InstallStatus::Available => (
            format!("{installed} → {latest}").into(),
            theme::text_muted(),
        ),
        InstallStatus::Installing => ("Updating…".into(), theme::text_muted()),
        InstallStatus::Installed => (format!("Updated to {latest}").into(), theme::green()),
        InstallStatus::Failed(error) => (error.clone(), theme::coral()),
    };
    let button_label = match entry.status {
        InstallStatus::Available => Some("Update"),
        InstallStatus::Failed(_) => Some("Retry"),
        InstallStatus::Installing | InstallStatus::Installed => None,
    };
    let agent = entry.agent;
    div()
        .h(px(ROW_HEIGHT))
        .flex_none()
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(12.))
        .when(index > 0, |row| {
            row.border_t_1().border_color(theme::divider())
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
                        .font_weight(FontWeight::MEDIUM)
                        .child(agent.name()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(detail_color)
                        .truncate()
                        .map(|line| match entry.status {
                            InstallStatus::Installing => line.child(shimmer(detail, detail_color)),
                            _ => line.child(detail),
                        }),
                ),
        )
        .children(button_label.map(|label| {
            action_button(("update", index), label, ButtonEmphasis::Primary)
                .on_click(cx.listener(move |banner, _, _, cx| banner.enqueue_agents([agent], cx)))
        }))
}

fn action_button(
    id: impl Into<ElementId>,
    label: &'static str,
    emphasis: ButtonEmphasis,
) -> Stateful<Div> {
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
        .font_weight(FontWeight::MEDIUM)
        .map(|button| match emphasis {
            ButtonEmphasis::Primary => button
                .bg(theme::text())
                .text_color(theme::current().background)
                .hover(|style| style.opacity(0.85)),
            ButtonEmphasis::Secondary => button
                .bg(theme::ink(0.1))
                .hover(|style| style.bg(theme::ink(0.16))),
        })
        .child(label)
}

fn chevron_rotation(expand_progress: f32) -> f32 {
    PI * expand_progress
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    fn sample_entry(agent: AgentCli, status: InstallStatus) -> UpdateEntry {
        UpdateEntry {
            agent,
            versions: VersionPair {
                installed: "1.0.0".into(),
                latest: "1.1.0".into(),
            },
            status,
        }
    }

    fn test_banner(entries: Vec<UpdateEntry>) -> UpdateBanner {
        UpdateBanner {
            entries,
            expand_transition: Presence::new(false),
            dismissal: Dismissal::Shown,
            _check_task: None,
            pending_installs: VecDeque::new(),
            install_task: None,
            installer: |_| Ok(()),
        }
    }

    #[test]
    fn ready_agents_includes_available_and_failed_only() {
        let banner = test_banner(vec![
            sample_entry(AgentCli::ClaudeCode, InstallStatus::Available),
            sample_entry(AgentCli::Codex, InstallStatus::Installing),
            sample_entry(AgentCli::Grok, InstallStatus::Failed("network".into())),
        ]);
        assert_eq!(
            banner.ready_agents(),
            vec![AgentCli::ClaudeCode, AgentCli::Grok]
        );
    }

    #[test]
    fn remaining_count_excludes_installed_entries() {
        let banner = test_banner(vec![
            sample_entry(AgentCli::ClaudeCode, InstallStatus::Installed),
            sample_entry(AgentCli::Codex, InstallStatus::Available),
        ]);
        assert_eq!(banner.remaining_count(), 1);
    }

    #[test]
    fn the_title_follows_install_progress() {
        let title = |statuses: Vec<InstallStatus>| {
            let agents = [AgentCli::ClaudeCode, AgentCli::Codex, AgentCli::Grok];
            test_banner(
                agents
                    .into_iter()
                    .zip(statuses)
                    .map(|(agent, status)| sample_entry(agent, status))
                    .collect(),
            )
            .title()
        };
        assert_eq!(
            title(vec![InstallStatus::Available, InstallStatus::Available]),
            "2 agent updates"
        );
        assert_eq!(
            title(vec![InstallStatus::Installed, InstallStatus::Installing]),
            format!("Updating {}…", AgentCli::Codex.name())
        );
        assert_eq!(
            title(vec![
                InstallStatus::Installed,
                InstallStatus::Failed("network".into())
            ]),
            "1 update failed"
        );
        assert_eq!(
            title(vec![InstallStatus::Installed, InstallStatus::Installed]),
            "Agents up to date"
        );
    }

    #[gpui::test]
    fn a_failed_install_opens_the_list(cx: &mut TestAppContext) {
        let banner = cx.new(|_| UpdateBanner {
            installer: |_| Err(CommandError::Failed("network".to_owned())),
            ..test_banner(vec![sample_entry(
                AgentCli::ClaudeCode,
                InstallStatus::Available,
            )])
        });
        banner.update(cx, |banner, cx| banner.install_all(cx));
        cx.run_until_parked();
        banner.read_with(cx, |banner, _| {
            assert!(matches!(banner.entries[0].status, InstallStatus::Failed(_)));
            assert!(banner.expand_transition.is_visible());
        });
    }

    #[gpui::test]
    fn the_banner_leaves_once_every_agent_is_up_to_date(cx: &mut TestAppContext) {
        let banner = cx.new(|_| {
            test_banner(vec![sample_entry(
                AgentCli::ClaudeCode,
                InstallStatus::Available,
            )])
        });
        banner.update(cx, |banner, cx| banner.install_all(cx));
        cx.run_until_parked();
        banner.read_with(cx, |banner, _| {
            assert!(matches!(banner.dismissal, Dismissal::Leaving { .. }));
        });
        cx.executor().advance_clock(DONE_LINGER);
        cx.run_until_parked();
        banner.read_with(cx, |banner, _| {
            assert!(matches!(banner.dismissal, Dismissal::Dismissed));
        });
    }

    #[test]
    fn chevron_points_down_when_closed_and_up_when_open() {
        assert_eq!(chevron_rotation(0.), 0.);
        assert!((chevron_rotation(1.) - PI).abs() < f32::EPSILON);
    }

    #[gpui::test]
    fn starting_second_update_does_not_cancel_in_flight_update(cx: &mut TestAppContext) {
        let banner = cx.new(|_| {
            test_banner(vec![
                sample_entry(AgentCli::ClaudeCode, InstallStatus::Available),
                sample_entry(AgentCli::Codex, InstallStatus::Available),
            ])
        });
        banner.update(cx, |banner, cx| {
            banner.enqueue_agents([AgentCli::ClaudeCode], cx);
            banner.enqueue_agents([AgentCli::Codex], cx);
        });
        cx.run_until_parked();
        banner.read_with(cx, |banner, _| {
            assert_eq!(banner.entries[0].status, InstallStatus::Installed);
            assert_eq!(banner.entries[1].status, InstallStatus::Installed);
            assert!(banner.install_task.is_none());
        });
    }

    #[gpui::test]
    fn install_all_queues_only_ready_entries_without_reinstalling_done_ones(
        cx: &mut TestAppContext,
    ) {
        let banner = cx.new(|_| {
            test_banner(vec![
                sample_entry(AgentCli::ClaudeCode, InstallStatus::Available),
                sample_entry(AgentCli::Codex, InstallStatus::Failed("timeout".into())),
                sample_entry(AgentCli::Grok, InstallStatus::Installed),
            ])
        });
        banner.update(cx, |banner, cx| {
            banner.enqueue_agents([AgentCli::ClaudeCode], cx);
            banner.install_all(cx);
        });
        cx.run_until_parked();
        banner.read_with(cx, |banner, _| {
            assert_eq!(banner.entries[0].status, InstallStatus::Installed);
            assert_eq!(banner.entries[1].status, InstallStatus::Installed);
            assert_eq!(banner.entries[2].status, InstallStatus::Installed);
            assert_eq!(banner.remaining_count(), 0);
        });
    }
}
