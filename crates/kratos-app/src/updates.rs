mod check;

use std::f32::consts::PI;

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
    frost::{floating_card, floating_shadow},
    motion::Presence,
    theme,
    ui::icon_button,
};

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

#[derive(Clone, Debug)]
struct UpdateEntry {
    agent: AgentCli,
    versions: VersionPair,
    status: InstallStatus,
}

#[derive(Clone, Copy)]
enum ButtonEmphasis {
    Secondary,
    Primary,
}

pub(crate) struct UpdateBanner {
    entries: Vec<UpdateEntry>,
    expand_transition: Presence,
    dismissed: bool,
    active_task: Option<Task<()>>,
}

impl UpdateBanner {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let task = cx.spawn(async move |banner, cx| {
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
            dismissed: false,
            active_task: Some(task),
        }
    }

    fn install_agents(&mut self, agents: Vec<AgentCli>, cx: &mut Context<Self>) {
        for entry in &mut self.entries {
            if agents.contains(&entry.agent) {
                entry.status = InstallStatus::Installing;
            }
        }
        cx.notify();
        self.active_task = Some(cx.spawn(async move |banner, cx| {
            for agent in agents {
                let result = cx
                    .background_spawn(async move { agent.install_update() })
                    .await;
                let status = match result {
                    Ok(()) => InstallStatus::Installed,
                    Err(error) => InstallStatus::Failed(error.to_string().into()),
                };
                let updated = banner.update(cx, |banner, cx| {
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

    fn ready_agents(&self) -> Vec<AgentCli> {
        self.entries
            .iter()
            .filter(|entry| {
                matches!(
                    entry.status,
                    InstallStatus::Available | InstallStatus::Failed(_)
                )
            })
            .map(|entry| entry.agent)
            .collect()
    }

    fn render_header(&self, expand_progress: f32, cx: &mut Context<Self>) -> Div {
        let count = self.entries.len();
        let title = if count == 1 {
            "1 agent update".to_owned()
        } else {
            format!("{count} agent updates")
        };
        let ready = self.ready_agents();
        let badges = self.entries.iter().enumerate().map(|(index, entry)| {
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
            .with_transformation(Transformation::rotate(radians(PI * (1. - expand_progress))));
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!ready.is_empty(), |header| {
                header.child(
                    action_button("update-all", "Update all", ButtonEmphasis::Secondary).on_click(
                        cx.listener(move |banner, _, _, cx| {
                            banner.install_agents(ready.clone(), cx);
                        }),
                    ),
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
                        banner.dismissed = true;
                        cx.notify();
                    }))
                    .child(Icon::X.render(11., theme::text_muted())),
            )
    }
}

impl Render for UpdateBanner {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_unfinished = self
            .entries
            .iter()
            .any(|entry| entry.status != InstallStatus::Installed);
        if self.dismissed || !has_unfinished {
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
        div().child(floating_card(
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
                        .child(detail),
                ),
        )
        .children(button_label.map(|label| {
            action_button(("update", index), label, ButtonEmphasis::Primary).on_click(
                cx.listener(move |banner, _, _, cx| banner.install_agents(vec![agent], cx)),
            )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_agents_includes_available_and_failed_only() {
        let entry = |agent, status| UpdateEntry {
            agent,
            versions: VersionPair {
                installed: "1.0.0".into(),
                latest: "1.1.0".into(),
            },
            status,
        };
        let banner = UpdateBanner {
            entries: vec![
                entry(AgentCli::ClaudeCode, InstallStatus::Available),
                entry(AgentCli::Codex, InstallStatus::Installing),
                entry(AgentCli::Grok, InstallStatus::Failed("network".into())),
            ],
            expand_transition: Presence::new(false),
            dismissed: false,
            active_task: None,
        };
        assert_eq!(
            banner.ready_agents(),
            vec![AgentCli::ClaudeCode, AgentCli::Grok]
        );
    }
}
